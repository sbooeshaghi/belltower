// Exercise the real private server and client. Only the provider and native picker are fixtures.
import assert from 'node:assert/strict';
import {execFileSync, spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {once} from 'node:events';
import {mkdtemp, mkdir, readFile, realpath, rm, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const root = fileURLToPath(new URL('../../',import.meta.url));
const server = resolve(process.argv[2] || join(root,'target/debug/bt-server'));
const tmp = await realpath(await mkdtemp(join(tmpdir(),'bt-personal-')));
const project = join(tmp,'Belltower'), other = join(tmp,'Another folder Ω');
const config = join(tmp,'config.toml');
const calls = [], titleRequests = [];
const provider = createServer(async (req,res) => {
  if (req.method === 'GET' && !req.headers.authorization) {
    res.writeHead(401);
    return res.end();
  }
  assert.equal(req.headers.authorization, 'Bearer fixture-model-key');
  if (req.method === 'GET') {
    res.writeHead(200,{'Content-Type':'application/json'});
    return res.end(JSON.stringify({data:[{id:'gpt-5.4',object:'model'}]}));
  }
  assert.equal(req.url, '/v1/chat/completions');
  let body = '';
  for await (const data of req) body += data;
  // A new chat also makes one independent, asynchronous title request.
  const request = JSON.parse(body);
  const title = request.messages[0].content.includes('short chat title');
  if (title) titleRequests.push(request.messages[1].content);
  else calls.push(request);
  res.writeHead(200,{'Content-Type':'text/event-stream'});
  const chunk = {id:'fixture',object:'chat.completion.chunk',created:1,model:'gpt-5.4',
    choices:[{index:0,delta:{role:'assistant',content:title ? request.messages[1].content : 'Fixture reply'},finish_reason:'stop'}]};
  res.end('data: '+JSON.stringify(chunk)+'\n\ndata: [DONE]\n\n');
});
provider.listen(0,'127.0.0.1');
await once(provider,'listening');
const image = process.env.BT_TEST_WORKER;
const baseFolder = image ? '/workspace' : project;
let browser;
async function launch(run) {
  const child = spawn(server,['--desktop','--database',join(tmp,'personal.sqlite')],{cwd:project,env:{
    ...Object.fromEntries(Object.entries(process.env).filter(([k]) => k.startsWith('BELLTOWER_ACCOUNT_') || k==='TMPDIR')),
    ...(image ? {BELLTOWER_WORKER_IMAGE:image,PATH:process.env.PATH,
      ...(process.env.DOCKER_HOST && {DOCKER_HOST:process.env.DOCKER_HOST})}
      : {BELLTOWER_TRUSTED_NATIVE:'1', PATH:'/usr/bin:/bin'}), HOME:tmp, BELLTOWER_CONFIG_DIR:tmp, BELLTOWER_AUTH_STORE:'file',
    BELLTOWER_DATA_DIR:join(root,'data'), BELLTOWER_SERVICE_CONFIG:'1', BELLTOWER_WEB_DEV:process.env.BELLTOWER_WEB_DEV || '0'
  },stdio:['pipe','pipe','inherit']});
  const exited = once(child,'exit');
  let page;
  try {
    const lines = createInterface({input:child.stdout});
    const [line] = await Promise.race([once(lines,'line'),exited]);
    assert.ok(line,'private server failed to start');
    const {port,secret} = JSON.parse(line);
    const base = 'http://127.0.0.1:'+port;
    const keys = base+'/api/admin/credentials';
    assert.equal((await fetch(keys)).status,401);
    assert.equal((await fetch(base+'/api/desktop/account-key',{method:'POST',headers:{Origin:base,'X-Belltower-Workspace':'1'}})).status,401);
    assert.equal((await fetch(base+'/chats',{headers:{'X-Belltower-Workspace':'1'}})).status,401);
    assert.equal((await fetch(base+'/workspace')).status,401);
    page = await browser.newPage({viewport:{width:1080,height:740}});
    page.setDefaultTimeout(9000);
    const errors = [];
    page.on('pageerror',error => errors.push(error.message));
    await page.addInitScript(path => {
      window.webkit = {messageHandlers:{personal:{postMessage:async action => {
        if (action === 'folder') return path;
        window.nativeAction = action;
      }}}};
    },other);
    await page.route(base+'/workspace',route => route.continue({headers:{...route.request().headers(),'X-Belltower-Launch':secret}}),{times:1});
    await page.goto(base+'/workspace#new-chat');
    await page.locator('#draft-input').waitFor();
    const browserToggle = page.locator('#show-details');
    await browserToggle.click();
    await page.locator(image ? '#file-address' : '#browser-empty').waitFor();
    assert.equal(await page.locator('#file-address').isVisible(),Boolean(image));
    await browserToggle.click();
    assert.equal(await page.evaluate(() => document.cookie),'');
    assert.equal((await page.request.get(keys)).status(),403);
    assert.equal((await page.request.get(keys,{headers:{'X-Belltower-Workspace':'1',Origin:'https://example.org'}})).status(),403);
    assert.equal((await page.request.post(base+'/api/desktop/account-key',{
      headers:{'X-Belltower-Workspace':'1',Origin:base},data:{}})).status(),404);
    const get = async path => (await page.request.get(base+path,{headers:{'X-Belltower-Workspace':'1'}})).json();
    await run(page,get);
    assert.deepEqual(errors,[]);
  } catch (error) {
    if (page) console.error((await page.locator('body').innerText()).slice(0,1200));
    throw error;
  } finally {
    await page?.close();
    child.stdin.end();
    const stop = setTimeout(() => child.kill(),5000);
    const [code] = await exited;
    clearTimeout(stop);
    assert.equal(code,0,'server must exit on parent EOF');
  }
}
try {
  await mkdir(project); await mkdir(other);
  await writeFile(join(tmp,'auth_token'),'existing-cli-token');
  await writeFile(config,'[connections.openai]\nbase_url="http://127.0.0.1:'+provider.address().port+'/v1"\ndefault_model="gpt-5.4"\n');
  browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE || undefined,headless:true});
  // Model the macOS consent boundary without reading any developer credentials.
  await launch(async (page,get) => {
    const unlocks = [];
    const credentials = [{kind:'model',id:'openai'},{kind:'search',id:'exa'}]
      .map(row => ({...row,locked:true,stored:true,writable:true,configured:false}));
    await page.route('**/api/admin/credentials', route => route.fulfill({json:{credentials}}));
    await page.route('**/api/admin/credentials/*/*/unlock',route => {
      unlocks.push(new URL(route.request().url()).pathname);
      if (unlocks.length === 1) return route.fulfill({status:403,json:{}});
      return route.fulfill({json:{credential:{...credentials[0],locked:false,configured:true}}});
    });
    await page.route('**/api/admin/credentials/model/openai/connect',route => {
      assert.equal(unlocks.length,2, 'Verification requires a successful unlock');
      assert.equal(route.request().postDataJSON().key,undefined);
      return route.fulfill({json:{tested:true,credential:{...credentials[0],locked:false,configured:true}}});
    });
    await page.route('**/api/desktop/preference',route => route.fulfill({json:{}}));
    const input = page.locator('#draft-input');
    await input.fill('Keep my draft');
    const unlock = page.getByRole('button',{name:'Unlock and connect'});
    await page.evaluate(() => window.refreshPrivateChat());
    await page.locator('#connect-search').click();
    await unlock.waitFor();
    await page.keyboard.press('Escape');
    assert.deepEqual(unlocks,[]);
    await input.press('Enter');
    await page.locator('#draft-status').getByText(/Keychain access was not granted/).waitFor();
    assert.equal((await get('/chats')).sessions.length,0,'Denied access never creates an empty chat');
    assert.equal(await input.inputValue(),'Keep my draft');
    await page.locator('#connect-llm').click();
    await unlock.waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(unlocks,['/api/admin/credentials/model/openai/unlock']);
    await unlock.click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.deepEqual(unlocks,Array(2).fill('/api/admin/credentials/model/openai/unlock'));
    assert.equal(await input.inputValue(),'Keep my draft');
    assert.equal(calls.length,0);
    // When both sources exist, a cloud grant must never trigger a Keychain prompt.
    const model = credentials[0];
    model.account_available = true;
    model.account_target = {kind:'model',id:'openai',provider:'openai',endpoint:'https://api.openai.com/v1'};
    Object.assign(model,{account:'test',source:'opensci',configured:true,locked:false});
    await page.evaluate(() => window.refreshPrivateChat());
    await page.locator('#draft-model').waitFor();
    assert.equal(await page.locator('#connect-llm').isVisible(),false);
    assert.equal(await page.getByText('Allow on this Mac').count(),0);
    assert.equal(unlocks.length,2);
    assert.equal(await input.inputValue(),'Keep my draft');
  });
  await launch(async (page,get) => {
    assert.equal(await page.locator('#draft-project').getAttribute('title'),baseFolder);
    assert.doesNotMatch(await page.locator('body').innerText(),/Docker|ORCID|Workspace name|Server token/);
    if (process.env.BT_FIRST_CHAT_PREVIEW) await page.screenshot({path:process.env.BT_FIRST_CHAT_PREVIEW});
    const input = page.locator('#draft-input');
    await input.fill('Review the observations');
    await input.press('Enter');
    await page.locator('.connect-provider input').waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await input.inputValue(),'Review the observations');
    assert.equal((await get('/chats')).sessions.length,0);
    await page.locator('#connect-llm').click();
    await page.selectOption('#connect-provider','openai');
    await page.locator('.connect-provider input').fill('   ');
    await page.getByRole('button',{name:'Save and connect'}).click();
    await page.getByText('Enter an API key.').waitFor();
    // A preference edit while a confirmation is open cannot redirect the key.
    const originalConfig = await readFile(config,'utf8');
    const otherOrigin = originalConfig.replace('127.0.0.1:', 'localhost:');
    assert.notEqual(otherOrigin,originalConfig);
    await writeFile(config,otherOrigin);
    const rejected = page.waitForResponse('**/api/admin/credentials/model/openai/connect');
    await page.locator('.connect-provider input').fill('rejected-test-key');
    await page.getByRole('button',{name:'Save and connect'}).click();
    assert.equal((await rejected).status(),409);
    await page.locator('.connect-provider').getByText(/access changed/).waitFor();
    assert.equal((await get('/api/admin/credentials')).credentials.find(v=>v.id==='openai').configured,false);
    assert.equal(await input.inputValue(),'Review the observations');
    await writeFile(config,originalConfig);
    assert.equal(await page.locator('.connect-provider input').count(),0);
    const refresh = page.waitForRequest('**/api/admin/credentials');
    await page.keyboard.press('Escape');
    await refresh;
    await page.locator('#connect-llm').click();
    await page.selectOption('#connect-provider','openai');
    await page.locator('.connect-provider input').fill('fixture-model-key');
    await page.getByRole('button',{name:'Save and connect'}).click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.equal(await input.inputValue(),'Review the observations');
    assert.equal(calls.length,0);
    // Lose the first create acknowledgement after the server has committed it.
    let original;
    await page.route('**/sessions', async route => {
      original = route.request().postDataJSON();
      const response = await route.fetch();
      assert.equal(response.status(),200);
      await route.fulfill({status:502,contentType:'text/plain',body:'Lost creation reply'});
    }, {times:1});
    await input.press('Enter');
    await page.locator('#draft-status').getByText('Lost creation reply').waitFor();
    const [committed] = (await get('/chats')).sessions;
    assert.ok(original.request_id);
    assert.notEqual(committed.session_id,original.request_id);
    assert.equal(calls.length,0);
    await page.reload();
    await input.waitFor();
    assert.equal(await input.inputValue(),'Review the observations');
    const retry = page.waitForRequest('**/sessions');
    await input.press('Enter');
    assert.deepEqual((await retry).postDataJSON(),original);
    await page.getByText('Fixture reply',{exact:true}).first().waitFor();
    assert.deepEqual((await get('/chats')).sessions.map(s => s.session_id),[committed.session_id]);
    assert.equal(calls.length,1);
    assert.ok(await page.locator('#details').isHidden());
    await page.locator('#participants').click();
    assert.equal(await page.locator('#humans .host-label').textContent(),'Host');
    assert.ok(await page.locator('#invite-members').isHidden());
    await page.keyboard.press('Escape');
    const folder = (await get('/chats')).sessions[0].project_root;
    if (image) assert.equal(join(folder,'..'),baseFolder);
    else assert.equal(await realpath(join(folder,'..')),project);
    assert.match(folder,/\/Chat-[^/]+$/);
    assert.equal(await page.locator('#chat-folder span').textContent(),folder.split('/').pop());
    await page.locator('#new-chat').click();
    await page.locator('#draft-project').click();
    await page.locator('#local-folder').click();
    assert.equal(await page.locator('#draft-project').getAttribute('title'),image ? 'Private host folder · '+other : other);
    if (image) {
      await page.locator('#draft-project').click();
      await page.locator('#native-note').waitFor();
      await page.locator('#new-isolated').click();
      assert.equal(await page.locator('#draft-project').getAttribute('title'),baseFolder);
      await page.locator('#draft-project').click();
      await page.locator('#local-folder').click();
    }
    await input.fill('Use the other folder');
    await page.getByRole('button',{name:'Use a new chat folder'}).click();
    assert.equal(await page.locator('#draft-project').getAttribute('title'),baseFolder);
    assert.equal(await input.inputValue(),'Use the other folder');
    await page.locator('#draft-project').click();
    await page.locator('#local-folder').click();
    await input.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).first().waitFor();
    assert.equal(calls.length,2);
    assert.equal((await get('/chats')).sessions[0].project_root,other);
    await page.locator('#show-details').click();
    await page.locator('#browser-home [data-page=files]').click();
    assert.equal(await page.locator('#file-root').textContent(),other);
    await page.locator('#file-edit').click();
    assert.equal(await page.locator('#file-address').inputValue(),other+'/');
    await page.keyboard.press('Escape');
    await page.locator('#show-details').click();
    await page.locator('#new-chat').click();
    await page.locator('#draft-audience').click();
    await page.getByText('Choose a shared host to add members.').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('#draft-attach').click();
    await page.getByRole('button',{name:'Web search provider'}).click();
    await page.selectOption('#connect-provider','exa');
    await page.locator('.connect-provider input').fill('fixture-search-key');
    await page.getByRole('button',{name:'Save and connect'}).click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.equal((await get('/api/workspace')).search_backend,'exa');
  });
  await launch(async (page,get) => {
    await page.locator('#draft-model').waitFor();
    if (process.env.BT_READY_SCREENSHOT) await page.screenshot({path:process.env.BT_READY_SCREENSHOT});
    assert.match(await page.locator('#draft-model').textContent(),/gpt-5.4/);
    assert.match(await page.locator('#connect-search').textContent(),/Exa/);
    assert.equal((await get('/chats')).sessions.length,2);
    assert.equal(await page.locator('#chats .chat-item').count(),2);
    const order = () => page.locator('.line[data-label]').evaluateAll(rows => rows.map(row => row.dataset.label.split(' — ')[0]));
    const titles = ['Use the other folder','Review the observations'];
    assert.deepEqual(await order(),titles);
    assert.deepEqual([...titleRequests].sort(),[...titles].sort());
    const sidebarRow = await page.locator('.line[data-label]').first().elementHandle();
    await page.locator('#chats .chat-item').filter({hasText:titles[1]}).click();
    await page.locator('#chats .chat-item[aria-current]').filter({hasText:titles[1]}).waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(await order(),titles);
    assert.ok(await sidebarRow.evaluate(row => row.isConnected),'Selection alone keeps sidebar rows mounted');
    const reply = page.locator('#message-input');
    // Restart with existing keys that require interactive access. Simulate
    // only macOS permission, leaving actual chat creation and dispatch live.
    const locked = (await get('/api/admin/credentials')).credentials;
    for (const row of locked) if (row.configured) Object.assign(row,{configured:false,locked:true});
    let prompts = 0;
    await page.route('**/api/admin/credentials',r => r.fulfill({json:{credentials:locked}}));
    await page.route('**/api/admin/credentials/*/*/unlock',r => {
      assert.equal(new URL(r.request().url()).pathname,'/api/admin/credentials/model/openai/unlock');
      if (++prompts === 1) return r.fulfill({status:403,json:{}});
      const row = locked.find(r => r.kind === 'model' && r.id === 'openai');
      return r.fulfill({json:{credential:Object.assign(row,{configured:true,locked:false})}});
    });
    await page.evaluate(() => window.refreshPrivateChat());
    assert.equal(prompts,0);
    await reply.fill('What changed?');
    await reply.press('Enter');
    await page.locator('#composer').getByText(/Keychain access was not granted/).waitFor();
    assert.equal(await reply.inputValue(),'What changed?');
    assert.equal(prompts,1);
    assert.equal(calls.length,2);
    await reply.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).nth(1).waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(await order(),[titles[1],titles[0]], 'A real message advances the chat and keeps the original title');
    assert.equal(prompts,2);
    await page.getByRole('button',{name:'Enable web search',exact:true}).waitFor();
    await page.locator('#new-chat').click();
    Object.assign(locked.find(r => r.kind === 'model' && r.id === 'openai'),{configured:false,locked:true});
    await page.evaluate(() => window.refreshPrivateChat());
    assert.match(await page.locator('#connect-llm').textContent(),/OpenAI/);
    assert.match(await page.locator('#connect-search').textContent(),/Exa/);
    assert.equal(prompts,2);
    const draft = page.locator('#draft-input');
    await draft.fill('Send with saved keys');
    await draft.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).first().waitFor();
    assert.equal(prompts,3,'Optional search must not prompt on send');
    assert.equal(calls.length,4);
    assert.equal((await get('/chats')).sessions.length,3);
    await page.unroute('**/api/admin/credentials/*/*/unlock');
    const exaUnlock = page.getByRole('button',{name:'Enable Exa search'});
    await page.route('**/api/admin/credentials/search/exa/unlock',r => {
      prompts++;
      const row = locked.find(r => r.kind === 'search' && r.id === 'exa');
      return r.fulfill({json:{credential:Object.assign(row,{configured:true,locked:false})}});
    });
    await page.locator('#new-chat').click();
    await exaUnlock.click();
    await exaUnlock.waitFor({state:'hidden'});
    assert.equal(prompts,4);
    await page.unroute('**/api/admin/credentials');
    await page.locator('#my-profile').click();
    await page.locator('#account-menu').getByText('Sign in with ORCID').click();
    assert.equal(await page.evaluate(() => window.nativeAction.action),'signin');
    await page.getByLabel('Choose host').selectOption('directory');
    assert.equal(await page.evaluate(() => window.nativeAction.action),'directory');
    const entry = {key:'there',name:'Personal',route:'/atlas',catalog:[
      {kind:'chat',id:'old',title:'Archived note'}, {kind:'chat',id:'new',title:'Atlas note'}
    ],archivedChats:['old']};
    await page.evaluate(entry => window.renderConversationDirectory([
      {key:'private',name:'This Mac',device:true}, entry,
      {key:'container',name:'Samples',route:'/atlas',archived:true,catalog:[{kind:'chat',id:'hidden',title:'Hidden note'}]}
    ],'private',[{route:'/atlas',name:'atlas',online:false}],false,'test-account'),entry);
    const offline = page.locator('#chats').getByRole('button',{name:/Atlas note/});
    await offline.waitFor();
    assert.equal(await offline.isDisabled(),true);
    assert.equal(await page.locator('#chats').getByText(/Archived note|Hidden note/).count(),0);
    assert.equal(await page.getByLabel('Choose host').locator('option[value=there]').evaluate(option => option.disabled),true);
    await page.evaluate(() => window.renderConversationDirectory([
      {key:'private',name:'This Mac',device:true},
      {key:'there',name:'Personal',route:'/atlas'}
    ],'private',[{route:'/atlas',name:'atlas',online:true}],false,'test-account'));
    const hosts = page.getByLabel('Choose host');
    assert.deepEqual((await hosts.locator('option').allTextContents()).slice(0,3),['This Mac','atlas','Join via link…']);
    await hosts.selectOption('there');
    assert.deepEqual(await page.evaluate(() => window.nativeAction),{action:'conversation',value:'there',kind:'new',id:''});
    assert.equal(await page.locator('#account-id').textContent(),'test-account');
    await page.locator('#settings').click();
    await page.getByRole('link',{name:'API keys',exact:true}).click();
    const other = page.getByRole('table',{name:'API keys'}).locator('tbody[data-provider="lab-api"]');
    await page.getByRole('button',{name:'Add provider'}).click();
    const form = page.locator('.custom-key');
    await form.locator('[name=provider]').fill('lab-api');
    await form.locator('[name=kind]').selectOption('other');
    await form.locator('[name=endpoint]').fill('https://api.example.org/v1');
    await form.locator('[name=secret]').fill('fixture-other-key');
    await form.getByRole('button',{name:'Save key'}).click();
    await other.getByText('lab-api',{exact:true}).waitFor();
    await other.getByRole('cell',{name:'Other API'}).waitFor();
    if (process.env.BT_KEY_SCREENSHOT) await page.screenshot({path:process.env.BT_KEY_SCREENSHOT});
    await other.getByRole('button',{name:'Replace key'}).click();
    await other.locator('input[type=password]').fill('fixture-updated-key');
    await other.getByRole('button',{name:'Save in OpenSci'}).click();
    await other.getByRole('button',{name:'Replace key'}).waitFor();
    assert.doesNotMatch(JSON.stringify(await get('/api/admin/credentials')),/fixture-(other|updated)-key/);
    await other.getByRole('button',{name:'Remove',exact:true}).click();
    await other.getByRole('button',{name:'Remove key'}).click();
    await other.waitFor({state:'hidden'});
    assert.ok(!(await get('/api/admin/credentials')).credentials.some(r => r.id === 'lab-api'));
    await page.locator('#leave-settings').click();
    const preserved = page.locator('#draft-input');
    await preserved.fill('Keep this draft while choosing a key');
    const rows = (await get('/api/admin/credentials')).credentials;
    const row = rows.find(r => r.kind === 'search' && r.id === 'exa');
    assert.equal(row.source,'opensci');
    assert.ok(row.account_available);
    assert.doesNotMatch(JSON.stringify(rows),/fixture-search-key/);
    assert.equal(await preserved.inputValue(),'Keep this draft while choosing a key');
    // A gateway may allow completions without advertising a model list.
    // Use a closed loopback port so this failure is deterministic and private.
    await page.locator('#settings').click();
    await page.getByRole('link',{name:'API keys',exact:true}).click();
    await page.getByRole('button',{name:'Add provider'}).click();
    await form.locator('[name=provider]').fill('Lab');
    await form.locator('[name=endpoint]').fill('https://127.0.0.1:1/v1');
    await form.locator('[name=secret]').fill('fixture-lab-key');
    await form.getByRole('button',{name:'Find models'}).click();
    await form.getByText(/Could not list models/).waitFor();
    await form.locator('[name=model]').fill('lab/alias');
    await form.getByRole('button',{name:'Save provider'}).click();
    await page.locator('tbody[data-provider=Lab]').getByText('Lab',{exact:true}).waitFor();
    assert.doesNotMatch(JSON.stringify(await get('/connections')),/fixture-lab-key/);
    await page.locator('#leave-settings').click();
    await page.locator('#draft-model').click();
    await page.locator('#model-connection').selectOption('Lab');
    await page.locator('#model-list').getByText('lab/alias',{exact:true}).click();
    assert.match(await page.locator('#draft-model').getAttribute('title'),/Lab · lab\/alias/);
    assert.equal(await preserved.inputValue(),'Keep this draft while choosing a key');
  });
  assert.equal(await readFile(join(tmp,'auth_token'),'utf8'),'existing-cli-token');
  assert.doesNotMatch(await readFile(config,'utf8'),/fixture-.*-key/);
  console.log('PASS private launch, explicit Keychain consent, isolation, draft, first reply, activity order, folder switch, independent search, restart and settings');
} finally {
  await browser?.close();
  provider.close();
  if (image) {
    const record = await readFile(join(tmp,'desktop-sandbox','scope.json'),'utf8').catch(() => null);
    if (record) {
      const {container,volume} = JSON.parse(record);
      assert.match(volume,/^bt-private-[a-f0-9-]{36}$/);
      assert.match(container,/^[a-f0-9]{64}$/);
      execFileSync('docker',['rm','-f',container]);
      execFileSync('docker',['volume','rm',volume]);
    }
  }
  await rm(tmp,{recursive:true,force:true});
}
