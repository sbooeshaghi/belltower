// Exercise the real private server and client. Only the provider and native picker are fixtures.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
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
const calls = [];
const provider = createServer(async (req,res) => {
  assert.equal(req.headers.authorization, 'Bearer fixture-model-key');
  if (req.method === 'GET') {
    res.writeHead(200,{'Content-Type':'application/json'});
    return res.end(JSON.stringify({data:[{id:'gpt-5.4',object:'model'}]}));
  }
  assert.equal(req.url, '/v1/chat/completions');
  let body = '';
  for await (const data of req) body += data;
  calls.push(JSON.parse(body));
  res.writeHead(200,{'Content-Type':'text/event-stream'});
  const chunk = {id:'fixture',object:'chat.completion.chunk',created:1,model:'gpt-5.4',
    choices:[{index:0,delta:{role:'assistant',content:'Fixture reply'},finish_reason:'stop'}]};
  res.end('data: '+JSON.stringify(chunk)+'\n\ndata: [DONE]\n\n');
});
provider.listen(0,'127.0.0.1');
await once(provider,'listening');
let browser;
async function launch(run) {
  const child = spawn(server,['--desktop','--database',join(tmp,'personal.sqlite')],{cwd:project,env:{
    PATH:'/usr/bin:/bin', HOME:tmp, BELLTOWER_CONFIG_DIR:tmp, BELLTOWER_AUTH_STORE:'file',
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
    assert.equal(await page.evaluate(() => document.cookie),'');
    assert.equal((await page.request.get(keys)).status(),403);
    assert.equal((await page.request.get(keys,{headers:{'X-Belltower-Workspace':'1',Origin:'https://example.org'}})).status(),403);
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
  await launch(async page => {
    const unlocks = [];
    const credentials = [{kind:'model',id:'openai'},{kind:'search',id:'exa'}]
      .map(row => ({...row,locked:true,stored:true,writable:true,configured:false}));
    await page.route('**/api/admin/credentials', route => route.fulfill({json:{credentials}}));
    await page.route('**/api/admin/credentials/*/*/unlock',route => {
      unlocks.push(new URL(route.request().url()).pathname);
      if (unlocks.length === 1) return route.fulfill({status:403,json:{}});
      return route.fulfill({json:{credential:{...credentials[0],locked:false,configured:true}}});
    });
    await page.route('**/api/desktop/preference',route => route.fulfill({json:{}}));
    const input = page.locator('#draft-input');
    await input.fill('Keep my draft');
    const unlock = page.getByRole('button',{name:'Unlock and connect'});
    await page.evaluate(() => window.refreshPrivateChat());
    await page.locator('#connect-search').click();
    await unlock.waitFor();
    await page.keyboard.press('Escape');
    await page.locator('#connect-llm').click();
    await unlock.waitFor();
    assert.deepEqual(unlocks,[]);
    await unlock.click();
    await page.getByText(/Keychain access was not granted/).waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(unlocks,['/api/admin/credentials/model/openai/unlock']);
    await unlock.click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.deepEqual(unlocks,Array(2).fill('/api/admin/credentials/model/openai/unlock'));
    assert.equal(await input.inputValue(),'Keep my draft');
    assert.equal(calls.length,0);
  });
  await launch(async (page,get) => {
    assert.equal(await page.locator('#draft-project').getAttribute('title'),project);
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
    await page.locator('.connect-provider input').fill('fixture-model-key');
    await page.getByRole('button',{name:'Save and connect'}).click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.equal(await input.inputValue(),'Review the observations');
    assert.equal(calls.length,0);
    await input.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).first().waitFor();
    assert.equal(calls.length,1);
    assert.ok(await page.locator('#details').isHidden());
    assert.ok(await page.locator('#task-people').isHidden());
    const folder = (await get('/chats')).sessions[0].project_root;
    assert.equal(await realpath(join(folder,'..')),project);
    assert.match(folder,/\/Chat-[^/]+$/);
    assert.equal(await page.locator('#chat-folder span').textContent(),folder.split('/').pop());
    await page.locator('#new-chat').click();
    await page.locator('#draft-project').click();
    assert.equal(await page.locator('#draft-project').getAttribute('title'),other);
    await input.fill('Use the other folder');
    await input.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).first().waitFor();
    assert.equal(calls.length,2);
    assert.equal((await get('/chats')).sessions[0].project_root,other);
    await page.locator('#new-chat').click();
    await page.locator('#connect-search').click();
    await page.selectOption('#connect-provider','exa');
    await page.locator('.connect-provider input').fill('fixture-search-key');
    await page.getByRole('button',{name:'Save and connect'}).click();
    await page.locator('.connect-provider').waitFor({state:'hidden'});
    assert.equal((await get('/api/workspace')).search_backend,'exa');
  });
  await launch(async (page,get) => {
    await page.locator('#draft-model').waitFor();
    assert.match(await page.locator('#draft-model').textContent(),/gpt-5.4/);
    assert.match(await page.locator('#connect-search').textContent(),/Exa/);
    assert.equal((await get('/chats')).sessions.length,2);
    assert.equal(await page.locator('#chats .chat-item').count(),2);
    const order = () => page.locator('.line[data-label]').evaluateAll(rows => rows.map(row => row.dataset.label.split(' — ')[0]));
    const titles = ['Use the other folder','Review the observations'];
    assert.deepEqual(await order(),titles);
    await page.locator('#chats .chat-item').filter({hasText:titles[1]}).click();
    await page.locator('#chats .chat-item[aria-current]').filter({hasText:titles[1]}).waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(await order(),titles);
    const reply = page.locator('#message-input');
    await reply.fill('What changed?');
    await reply.press('Enter');
    await page.getByText('Fixture reply',{exact:true}).nth(1).waitFor();
    await page.evaluate(() => window.refreshPrivateChat());
    assert.deepEqual(await order(),[titles[1],titles[0]], 'A real message advances the chat and keeps the original title');
    await page.locator('#new-chat').click();
    await page.locator('#my-profile').click();
    await page.locator('#account-menu').getByText('Sign in with ORCID').click();
    assert.equal(await page.evaluate(() => window.nativeAction.action),'signin');
    await page.getByLabel('Choose host').selectOption('directory');
    assert.equal(await page.evaluate(() => window.nativeAction.action),'directory');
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
    await page.locator('a[href="#settings/models"]').click();
    await page.locator('[data-provider=openai] .key-actions button').first().waitFor();
    assert.doesNotMatch(await page.locator('body').innerText(),/administrator token|fixture-model-key/i);
    await page.locator('[data-provider=openai][data-kind=model]').getByRole('button',{name:'Remove',exact:true}).click();
    await page.getByRole('button',{name:'Remove key',exact:true}).click();
    await page.getByText('Stored key removed.').waitFor();
    await page.locator('#leave-settings').click();
    await page.getByRole('button',{name:'Connect to LLM'}).waitFor();
    assert.match(await page.locator('#connect-search').textContent(),/Exa/);
  });
  assert.equal(await readFile(join(tmp,'auth_token'),'utf8'),'existing-cli-token');
  assert.doesNotMatch(await readFile(config,'utf8'),/fixture-.*-key/);
  console.log('PASS private launch, explicit Keychain consent, isolation, draft, first reply, activity order, folder switch, independent search, restart and settings');
} finally {
  await browser?.close();
  provider.close();
  await rm(tmp,{recursive:true,force:true});
}
