// End-to-end browser checks with isolated, deterministic host responses.
// PLAYWRIGHT_MODULE and CHROME_EXECUTABLE may point at an existing installation.
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import {readFile} from 'node:fs/promises';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assets = new URL('../../crates/bt-web/src/workspace/', import.meta.url);
const site = 'https://workspace-test.invalid';
const host = '/connect/' + 'a'.repeat(64) + '/workspace';
const clone = '/connect/' + 'b'.repeat(64) + '/workspace';
const first = randomUUID(), second = randomUUID(), labChat = randomUUID(), otherChat = randomUUID(), branch = randomUUID();
const owner = '0000-0000-0000-0001', lior = '0000-0000-0000-0002';
const session = (id, name) => ({
  session_id:id, display_name:name, project_root:'/workspace', connection_id:'openrouter', settings_revision_id:1, status:'Active',
});
const spaces = [
  {id:first, name:'Assay', owner}, {id:second, name:'Combinatorics', owner:lior},
];
const sessions = {
  [host]:{[first]:[session(labChat,'Lab notes')], [second]:[session(otherChat,'Lab notes')]},
  [clone]:{[first]:[session(labChat,'Lab notes')]},
};
const file = (route, space) => route === clone ? 'clone.csv' : space === first ? 'plate.csv' : 'coefficients.txt';
const audiences = new Map(), posts = [], roots = [], errors = [], invitations = [];
let subject = owner, failFirstPost = true;
const guestRequests = new Set();
let textOnly = false, pending = [], readiness = 'ready', peerError, workspaceError;
const index = await readFile(new URL('index.html', assets), 'utf8');
const browser = await chromium.launch({
  executablePath:process.env.CHROME_EXECUTABLE || undefined, headless:true,
});
try {
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(5000);
  await page.route('**/*', async intercept => {
    const req = intercept.request(), url = new URL(req.url());
    if (url.origin !== site) return intercept.abort();
    const path = url.pathname, json = value => intercept.fulfill({json:value});
    if (peerError) {
      if (path === host) return intercept.fulfill({contentType:'text/html',
        body:'<p id="loading"></p><script type="module" src="/connect/bootstrap.mjs"></script>'});
      if (path === '/connect/hosts/'+host.split('/')[2]) return peerError === 'network' ? intercept.abort() : intercept.fulfill(peerError);
      const name = path.split('/').at(-1);
      const source = path.startsWith('/connect/assets/') ? new URL(name,assets) : new URL('../routed-host/'+name,import.meta.url);
      return intercept.fulfill({contentType:'text/javascript',body:await readFile(source)});
    }
    if (path === host || path === clone) {
      const bootstrap = `<script type="module">
        import {configureWorkspaceTransport} from '/workspace/live.mjs';
        configureWorkspaceTransport(async (path, init) => {
          const response = await fetch(path, {...init, headers:{...init?.headers, 'X-Fixture-Host':location.pathname}});
          if (${pending.length > 0} && path.endsWith('/events/stream') && response.ok) {
            // An active turn stays live while the user navigates its controls.
            await response.body.cancel();
            return new Response(new ReadableStream({start(controller) {
              init.signal.addEventListener('abort', () => controller.close(), {once:true});
            }}), {headers:response.headers});
          }
          return response;
        }, location.pathname, ${JSON.stringify(subject)});
        await import('/workspace/app.mjs');
      </script>`;
      return intercept.fulfill({contentType:'text/html', body:index.replace('<script type="module" src="/workspace/app.mjs"></script>',bootstrap)});
    }
    if (path === '/workspace.css' || path.startsWith('/workspace/')) {
      const name = path === '/workspace.css' ? 'style.css' : path.split('/').at(-1);
      const type = name.endsWith('.css') ? 'text/css' : name.endsWith('.woff2') ? 'font/woff2' : 'text/javascript';
      return intercept.fulfill({contentType:type, body:await readFile(new URL(name, assets))});
    }
    const route = req.headers()['x-fixture-host'];
    if (!sessions[route]) return intercept.fulfill({status:404});
    const members = [{subject:owner,name:'Sina'}, {subject:lior,name:'Lior'}];
    if (path === '/api/workspace') {
      const space = url.searchParams.get('space') || first;
      if (space === first && route === host) members.push({subject:'alice',name:'Alice'});
      return json({live:true,project_root:'/workspace',hosted:{
        space, text_only:textOnly, project_folders:!textOnly, reasoning_levels:true, connection_id:"openrouter", spaces:spaces.filter(s => sessions[route][s.id]), account:{subject,can_manage_provider_keys:subject===owner}, members,
      }});
    }
    if (path === '/api/spaces/'+first+'/invite' && req.method() === 'POST') {
      invitations.push({route,space:first});
      return json({url:site+route+'#invite='+'a'.repeat(43)+'&space='+first});
    }
    const [, w, space, part, id, action] = path.split('/');
    const chats = sessions[route][space];
    if (w !== 'w' || !chats) return intercept.fulfill({status:404});
    if (textOnly) {
      const endpoint = part === 'sessions' && id ? path.split('/').slice(5).join('/') : part;
      guestRequests.add(req.method()+' '+endpoint);
    }
    if (part === 'chats' && workspaceError) return intercept.fulfill({status:503,contentType:'text/plain',body:workspaceError});
    if (part === 'chats') return json({sessions:chats,incoming:{},direct_incoming:{}});
    if (part === 'connections') return json({connections:[{id:'openrouter',default_model:'lab/default'}]});
    if (part === 'models') return path.endsWith('/endpoints') ? json({endpoints:[{provider:'Test provider',tag:'test-provider',supported_parameters:['reasoning']}]}) : json({
      connections:[{provider:'openrouter',default_model:'lab/default',probe_ready:readiness==='ready',readiness_state:readiness,
        models:[{model_id:'lab/default'}, {model_id:'lab/alternate'}]}]});
    if (part === 'projects') {
      if (route === clone) return intercept.fulfill({status:503,json:{message:'The workspace folder is unavailable.'}});
      const folder = url.searchParams.get('path');
      return json({folders:folder ? [] : ['Proofs','Raw data'],after:null});
    }
    if (part === 'direct') return json({session_id:'human-dm',branch_id:branch});
    if (part === 'sessions' && !id) {
      const data = req.postDataJSON(), root = session(randomUUID(),data.display_name);
      root.project_root = data.project ? '/workspace/'+data.project : '/workspace';
      root.model_id = data.model_id;
      roots.push({route,space,root,data}); chats.unshift(root); audiences.set(root.session_id,data.audience);
      return json({session:root,branch:{branch_id:branch}});
    }
    const selected = chats.find(chat => chat.session_id === id);
    if (!selected && id !== 'human-dm') return intercept.fulfill({status:404});
    if (part === 'sessions' && !action && req.method() === 'POST') {
      Object.assign(selected,req.postDataJSON()); return json({session:selected});
    }
    if (action === 'reasoning') {
      if (req.method() === 'GET') return json({revision:selected.settings_revision_id,effort:selected.effort ?? null,pinned:false});
      const change = req.postDataJSON();
      assert.equal(change.settings_revision_id,selected.settings_revision_id);
      selected.effort = change.effort; selected.settings_revision_id++;
      return json({session:selected});
    }
    if (action === 'location') return json({root_session_id:id,active_branch_id:branch});
    if (action === 'workflow') return json({inspection:{nodes:[{session:selected,active_branch_id:branch,runtime_state:'Idle'}]}});
    if (action === 'task-usage') {
      const usage = {calls:0,tokens:0,tool_calls:0,turn_duration_ms:0,models:[]};
      return json({root_session_id:id,total:usage,sessions:[{session_id:id,usage}]});
    }
    if (action === 'audience') return json({readers:audiences.get(id)?.map(subject => ({subject})) ?? null});
    if (action === 'directory') return json({entries:[selected?.project_root === '/workspace/Proofs' ? 'Proof.lean' : file(route,space)],more:false});
    if (action === 'file' && url.searchParams.get('path') === 'plate.csv') return intercept.fulfill({contentType:'text/csv',body:'sample,count\nA01,12\n'});
    if (path.endsWith('/chat/window')) return json({events:[],context:pending,older:null,cursor:pending.at(-1)?.seq_id ?? 0});
    if (path.endsWith('/events/stream')) {
      await new Promise(resolve => setTimeout(resolve,150));
      return intercept.fulfill({contentType:'text/event-stream',body:': heartbeat\n\n'}).catch(() => {});
    }
    if (action === 'message' || action === 'chat') {
      if (textOnly && action === 'chat') return json({outcome:'appended'});
      posts.push({route,space,id,action,data:req.postDataJSON()});
      if (failFirstPost) {
        failFirstPost = false;
        return intercept.fulfill({status:503,body:'Connection interrupted'});
      }
      return json({outcome:'dispatched'});
    }
    return json({});
  });
  const workspace = (route, space) => route+'?space='+space;
  const open = (route, space, id) => page.goto(site+workspace(route,space)+'&task='+id);
  const choose = async (route, space) => {
    await page.getByLabel('Work in workspace').selectOption(workspace(route,space));
    await page.waitForURL(site+workspace(route,space)+'#new-chat');
  };
  async function checkFiles(name) {
    await page.locator('#app').waitFor({state:'visible'});
    if (!(await page.locator('#details').isVisible())) await page.locator('#show-details').click();
    const launch = page.locator('#browser-home [data-page=files]');
    if (await launch.isVisible()) await launch.click();
    await page.locator('.file-link').getByText(name,{exact:true}).waitFor();
  }
  for (const [failure, message] of [
    ['network', 'OpenSci could not look up the host.'],
    [{status:503,json:{code:'host_offline'}}, 'This host is offline.'],
    [{status:503,contentType:'text/plain',body:'OpenSci unavailable'}, 'OpenSci could not look up the host.'],
    [{status:404}, 'This host is not enrolled.'],
    [{status:401}, 'Sign in to open this workspace.'],
  ]) {
    peerError = failure;
    await page.goto(site+host);
    await page.locator('#loading').getByText(message,{exact:false}).waitFor();
  }
  peerError = null;
  workspaceError = 'The host is online, but the workspace could not start. Ask the host operator to check Docker.';
  await open(host,first,labChat);
  await page.locator('#loading').getByText(workspaceError,{exact:true}).waitFor();
  workspaceError = null;
  const approve = {ToolApprovalRequested:{call_id:'observe',tool_name:'read'}};
  const ask = {ToolCallRequested:{call_id:'question',tool_name:'ask',arguments:{question:'Which sample?'}}};
  const turn = randomUUID();
  const history = (...payloads) => payloads.map((payload,i) => ({event_id:randomUUID(),seq_id:i+1,
    session_id:labChat,branch_id:branch,turn_id:turn,occurred_at:[2026,1,0,0,0,0,0,0,0],payload}));
  for (const guest of [true,false]) {
    textOnly = guest;
    subject = 'alice';
    sessions[host][first][0].model_id = 'lab/default';
    pending = history({TurnStarted:{turn_id:turn}},approve);
    await open(host,first,labChat);
    const actions = page.locator('#live-actions');
    await actions.waitFor();
    if (guest) {
      await actions.getByText('Waiting for the host owner to review the tool request.').waitFor();
      assert.equal(await actions.getByRole('button').count(),0);
      const model = page.getByRole('button',{name:'Model: lab/default'});
      assert.equal(await model.isDisabled(),true);
      // The same live turn and measured usage give full collaborators Stop and Limits.
      await page.locator('#agent-activity').getByText('Awaiting approval').waitFor();
      await page.locator('#usage-metrics').waitFor();
      for (const id of ['stop-turn','edit-budget','add-agent']) assert.equal(await page.locator('#'+id).isVisible(),false,id);
      assert.equal(await page.locator('#chat-folder').isDisabled(),true);
      if (!(await page.locator('#details').isVisible())) await page.locator('#show-details').click();
      for (const selector of ['#launch-form','[data-page=files]','[data-page=terminal]'])
        assert.equal(await page.locator('#browser-home').locator(selector).isVisible(),false,selector);
      const graph = page.locator('#browser-home [data-page=graph]');
      await graph.focus(); await page.keyboard.press('Enter');
      await page.locator('#graph-panel').waitFor();
      await page.keyboard.press('Escape');
      await page.locator('#chats .chat-more').first().focus();
      await page.keyboard.press('Enter');
      await page.locator('#copy-chat-link').waitFor();
      for (const id of ['rename-chat','export-session']) assert.equal(await page.locator('#'+id).isVisible(),false,id);
      await page.keyboard.press('Escape');
      await page.locator("#settings").click();
      await page.locator("#settings-general").waitFor();
      assert.equal(await page.locator("#chat-approval-setting").isVisible(),false);
      await page.locator("#leave-settings").click();
      const compose = page.locator('#message-input');
      await compose.fill('@');
      await page.locator('#mention-options [role=option]').first().waitFor();
      assert.equal(await page.locator('#mention-options').getByRole('option',{name:'Agent',exact:true}).count(),0);
      await compose.fill('I can see the request.');
      const sent = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/'+labChat+'/chat'));
      await compose.press('Enter'); await sent;
    } else {
      await actions.getByRole('button',{name:'Approve once'}).waitFor();
      await actions.getByRole('button',{name:'Deny',exact:true}).waitFor();
      await page.locator('#stop-turn').waitFor();
      await page.locator('#edit-budget').waitFor();
    }
    delete sessions[host][first][0].model_id;
    pending = history(ask,{TurnFinished:{status:'awaiting_input'}});
    await open(host,first,labChat);
    if (guest) {
      await actions.getByText('Waiting for the host owner to answer the agent’s question.').waitFor();
      assert.equal(await actions.getByRole('textbox').count(),0);
      assert.equal(await page.locator('#change-model').isVisible(),false);
      await page.getByRole('button',{name:'Direct messages',exact:true}).click();
      await page.locator('#contacts').getByRole('button',{name:/Lior/}).click();
      await page.locator('#direct-input').fill('Separate note');
      await page.waitForFunction(() => !document.getElementById("direct-send").disabled);
      const direct = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/human-dm/chat'));
      await page.locator('#direct-input').press('Enter'); await direct;
      assert.equal(await page.locator('#direct-export').isVisible(),false);
      // Check the requests the guest made, including background refreshes and keyboard actions.
      assert.deepEqual([...guestRequests].sort(),
        ['GET audience','GET chat/window','GET chats','GET events/stream','GET location','GET task-usage','GET workflow','POST chat','POST direct'].sort());

    } else {
      await actions.getByRole('textbox',{name:'Which sample?'}).waitFor();
    }
  }
  pending = [];
  subject = owner;
  readiness = 'missing_auth';
  await open(host,first,labChat);
  await page.locator('#change-model').click();
  await page.locator('#model-readiness').getByText(/Configure credentials for this connection on the host/).waitFor();
  await page.locator('#close-model').click();
  readiness = 'ready';
  await page.locator('#change-model').click();
  await page.locator('#model-list').getByText('lab/default',{exact:true}).waitFor();
  assert.equal(await page.locator('#model-readiness').isVisible(),false);
  await page.locator('#close-model').click();
  await open(host,first,labChat);
  await page.locator('#title').getByText('Lab notes').waitFor();
  await checkFiles('plate.csv');
  await page.locator('.file-link').getByText('plate.csv',{exact:true}).click();
  const fileCell = page.locator('#file-body').getByText('A01',{exact:true});
  await fileCell.waitFor();
  const leftToggle = page.locator('#show-sidebar'), rightToggle = page.locator('#show-details');
  const reply = page.getByRole('textbox',{name:'Message',exact:true});
  await reply.fill('Keep this draft');
  const resize = async width => {
    await page.setViewportSize({width,height:800});
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  };
  for (const width of [1024,814,680,390]) {
    await resize(width);
    const [left,right,chat,files,title] = await Promise.all([leftToggle,rightToggle,page.locator('#workspace'),page.locator('#details'),page.locator('#title')].map(node => node.boundingBox()));
    assert.ok(left.y < 12 && left.x < 12 && width-right.x-right.width < 12 && Math.abs(left.y-right.y) < 1, 'Both tray buttons stay at the top corners');
    assert.ok(title.y < left.y + left.height && title.y + title.height > left.y && title.x >= left.x + left.width && title.x + title.width <= right.x, 'The chat title fits between the toggles on the same row');
    assert.equal(await leftToggle.getAttribute('aria-expanded'),String(width > 600));
    assert.equal(await rightToggle.getAttribute('aria-expanded'),'true');
    assert.ok(width > 710 ? files.x >= chat.x+chat.width-1 : files.y >= chat.y+chat.height-1, 'The browser has its own space');
    assert.ok(chat.width >= 329, 'Chat stays usable with the browser open');
  }
  await page.locator('#participants').click();
  const roster = await page.locator('#task-people .roster').boundingBox();
  assert.ok(roster.x >= 0 && roster.x + roster.width <= 390, 'The participant list fits on a narrow screen');
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#participants').evaluate(el => el === document.activeElement),true);
  await leftToggle.press('Enter');
  assert.equal(await page.locator('#sidebar').isVisible(),true);
  assert.equal(await page.locator('#workspace').isVisible(),false);
  assert.equal(await page.locator('#title').isVisible(),false);
  await rightToggle.press('Enter');
  assert.equal(await leftToggle.getAttribute('aria-expanded'),'false');
  await rightToggle.click(); await rightToggle.click();
  assert.equal(await page.locator('#file-address').inputValue(),'/plate.csv');
  assert.equal(await fileCell.isVisible(),true);
  assert.equal(await reply.inputValue(),'Keep this draft');
  await resize(814);
  assert.equal(await leftToggle.getAttribute('aria-expanded'),'true');
  await leftToggle.click();
  await resize(390); await resize(1280);
  assert.equal(await leftToggle.getAttribute('aria-expanded'),'false', 'Returning to desktop preserves manual collapse');
  await leftToggle.click();
  await reply.fill('');
  await page.locator('#usage-subagents').click();
  await page.locator('#details #graph-panel').waitFor({state:'visible'});
  await page.locator('#new-chat').click();
  await page.getByRole('textbox',{name:'First message',exact:true}).waitFor({state:'visible'});
  assert.equal(await page.locator('#details').isVisible(),false,'A new draft closes the previous chat’s graph');
  await page.goBack();
  await page.locator('#details #graph-panel').waitFor({state:'visible'});
  assert.equal(await reply.isVisible(),true,'Returning to the chat restores its composer and graph');
  await page.locator('#new-chat').click();
  assert.equal(await page.locator('#title').isVisible(),false, 'A draft does not display a previous chat title');
  await page.getByRole('textbox',{name:'First message',exact:true}).fill('Unsent in Assay');
  const bounds = await page.locator('.draft-form').boundingBox();
  assert.ok(bounds.y + bounds.height > 750 && bounds.y + bounds.height <= 800, 'Composer docks at the bottom');
  assert.ok((await page.locator('.draft-welcome').boundingBox()).y < bounds.y - 70);
  await page.locator('#draft-audience').click();
  await page.getByRole('button',{name:'Invite to workspace…'}).click();
  await page.getByRole('heading',{name:'Invite to Assay'}).waitFor();
  assert.equal(invitations.length,0,'Reviewing the destination does not create an invitation');
  await page.getByRole('button',{name:'Create invite link'}).click();
  await page.getByLabel('Single-use workspace invitation').waitFor();
  assert.deepEqual(invitations,[{route:host,space:first}]);
  await page.locator('#spaces-dialog').getByRole('button',{name:'Close'}).click();
  await page.getByLabel('Work in workspace').selectOption('join');
  await page.getByLabel('Invitation or chat link').fill('https://other.invalid/connect/'+'c'.repeat(64)+'/workspace');
  await page.getByRole('button',{name:'Open link'}).click();
  assert.equal(await page.locator('#draft-join-link').evaluate(el => el.validity.valid),false);
  await page.getByRole('button',{name:'Cancel',exact:true}).click();
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'Unsent in Assay');
  await choose(host,second);
  assert.equal(await page.getByRole('button',{name:'Invite people'}).count(),0,'Guest cannot offer invitations');
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'');
  assert.equal(await page.evaluate(() => document.activeElement.id),'draft-input','Workspace opens ready to type');
  await choose(host,first);
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'Unsent in Assay');
  assert.equal(roots.length,0);

  await choose(host,second);
  await page.locator('#draft-model').getByText('default',{exact:true}).waitFor();
  await page.locator('#draft-project').click();
  await page.locator('.folder-choice').getByText('Proofs',{exact:true}).click();
  await page.getByRole('button',{name:'Use this folder'}).click();
  await page.locator('#draft-model').click();
  await page.locator('#model-list').getByRole('button',{name:/lab\/alternate/}).click();
  await page.locator('#automatic-route').click();
  await page.locator('#draft-model').getByText('alternate',{exact:true}).waitFor();
  await page.locator('#draft-audience').click();
  await page.getByLabel('Specific people').check();
  await page.locator('#audience-people').getByLabel('Lior').check();
  assert.equal(await page.locator('#audience-people').getByText('Alice').count(),0);
  await page.locator('#apply-audience').click();
  await page.reload();
  await page.locator('#draft-model').getByText('alternate',{exact:true}).waitFor();
  await page.locator('#draft-project').getByText('Proofs').waitFor();
  await page.locator('#draft-audience').getByText('Members (2)').waitFor();
  if (process.env.BT_DRAFT_SCREENSHOT) await page.screenshot({path:process.env.BT_DRAFT_SCREENSHOT});
  await page.locator('#draft-limits').click();
  await page.locator('#budget-cost').fill('2');
  await page.locator('#save-budget').click();
  await page.locator('#draft-reasoning select').selectOption('medium');
  await page.getByRole('textbox',{name:'First message',exact:true}).fill('@Lior hello');
  await page.locator('#draft-send').click();
  await page.locator('#draft-status').getByText(/Send again/).waitFor();
  await page.locator('#draft-send').click();
  await page.waitForURL('**/*task=*');
  assert.equal(roots.length,1);
  assert.equal(roots[0].space,second);
  assert.deepEqual(roots[0].data.audience,[lior]);
  assert.equal(roots[0].data.project,'Proofs');
  assert.deepEqual(roots[0].data.budget,{max_cost_usd:2});
  assert.equal(roots[0].root.effort,'medium');
  await page.locator('#chat-reasoning select').selectOption('high');
  await page.waitForFunction(() => document.querySelector('#chat-reasoning select').value === 'high');
  assert.equal(await page.locator('#chat-folder span').textContent(),'/workspace/Proofs');
  await page.waitForFunction(() => document.getElementById('participants').textContent === 'Members (2)');
  assert.equal(roots[0].data.model_id,'lab/alternate');
  assert.equal(roots[0].root.provider_endpoint,null);
  assert.equal(posts.length,2);
  assert.equal(posts[0].action,'chat');
  assert.equal(posts[0].data.message_id,posts[1].data.message_id);
  assert.equal(posts[1].id,roots[0].root.session_id);
  await checkFiles('Proof.lean');
  await page.locator('#participants').click();
  await page.locator('#humans').getByText('Lior').waitFor();
  await page.locator('#participants').click();
  await page.locator('#new-chat').click();
  await page.locator('#draft-model').click();
  await page.locator('#model-list').getByRole('button',{name:/lab\/alternate/}).click();
  await page.locator('#endpoint-table').getByRole('button',{name:/Test provider/}).click();
  await page.getByRole('textbox',{name:'First message',exact:true}).fill('Count the coefficients');
  await page.locator('#draft-send').click();
  await page.waitForURL('**/*task=*');
  assert.equal(posts.at(-1).action,'message');
  assert.equal(roots.at(-1).root.model_id,'lab/alternate');
  assert.equal(roots.at(-1).root.provider_endpoint,'test-provider');
  assert.equal(posts.at(-1).space,second);
  assert.deepEqual(roots.at(-1).data.audience,[],'A fresh draft is private by default');

  const group = page.getByRole('button',{name:'Group chats by workspace'});
  assert.equal(await group.getAttribute('aria-pressed'),'false');
  assert.ok(await page.locator('#chats .dot').count() >= 3);
  assert.equal(await page.locator('#chats small').count(),0);
  await group.click();
  const assay = page.locator('#chats details').filter({hasText:'Assay'});
  await assay.locator('summary').click();
  await assay.getByRole('button',{name:'Lab notes'}).click();
  await page.waitForURL(site+workspace(host,first)+'&task='+labChat);
  await page.getByRole('button',{name:'Direct messages',exact:true}).click();
  await page.locator('#contacts').getByRole('button',{name:/Lior/}).click();
  await page.locator('#direct-input').waitFor({state:'visible'});
  assert.equal(await page.locator('#details').isVisible(),false);
  await page.locator('#new-chat').click();
  await choose(host,second);
  await group.click();
  await page.locator('#chats').getByRole('button',{name:/DM · Lior.*Assay/}).click();
  await page.waitForURL(site+workspace(host,first)+'#dm/'+lior);
  await page.locator('#direct-title').getByText('Lior').waitFor();
  assert.equal(await page.locator('#title').isVisible(),false, 'Only the DM title is visible in direct messages');
  assert.equal(await page.locator('#details').isVisible(),false);

  // A second, authenticated host has the same workspace and chat IDs after a clone.
  await open(clone,first,labChat);
  await checkFiles('clone.csv');
  await page.locator('#new-chat').click();
  const picker = page.getByLabel('Work in workspace');
  assert.equal(await picker.locator('optgroup').count(),2);
  await choose(host,first);
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'Unsent in Assay');
  await choose(clone,first);
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'');
  await page.locator('#draft-project').click();
  const folderDialog = page.locator('#draft-project-dialog');
  await folderDialog.getByText('The workspace folder is unavailable.').waitFor();
  assert.equal(await folderDialog.getByRole('button',{name:'Use this folder'}).isDisabled(),true);
  await folderDialog.getByRole('button',{name:'Close folder picker'}).click();
  assert.equal(await page.locator('#draft-project strong').textContent(),'Folder');

  subject = lior;
  await open(clone,first,labChat);
  await page.locator('#new-chat').click();
  assert.equal(await picker.locator('optgroup').count(),1);
  assert.equal(await page.locator('#chats').getByText('Count the coefficients').count(),0);
  await page.setViewportSize({width:390,height:740});
  await page.getByRole('textbox',{name:'First message',exact:true}).waitFor({state:'visible'});
  const fits = await page.locator('.draft-card').evaluate(card => card.scrollWidth <= card.clientWidth+2 && card.getBoundingClientRect().right <= innerWidth);
  assert.ok(fits,'The three selectors and model fit a narrow composer');
  await page.getByLabel('Work in workspace').selectOption('join');
  await page.getByLabel('Invitation or chat link').fill(site+workspace(host,second)+'&task='+otherChat);
  await page.getByRole('button',{name:'Open link'}).click();
  await page.waitForURL(site+workspace(host,second)+'&task='+otherChat);
  await page.locator('#title').getByText('Lab notes').waitFor();

  // Exercise the Mac rail with trusted input through its closed shadow root.
  await resize(814);
  const desktop = await page.context().newCDPSession(page);
  await desktop.send('Network.setUserAgentOverride',{userAgent:await page.evaluate(() => navigator.userAgent+' BelltowerDesktop/2')});
  await page.reload();
  await page.locator('#app').waitFor({state:'visible'});
  const [railScript,railStyle] = await Promise.all(['rail.js','rail.css'].map(file =>
    readFile(new URL('./home/'+file,import.meta.url),'utf8')));
  await page.evaluate(() => {
    window.navigationEvents = [];
    window.webkit = {messageHandlers:{workspaceNavigation:{postMessage: message => window.navigationEvents.push(message)}}};
  });
  await page.addScriptTag({content:railScript});
  await page.evaluate(styles => window.renderWorkspaceRail([
    {key:'a',route:'/workspace',name:'Assay',ownerName:'You',device:true},
    {key:'b',route:'/workspace',name:'Combinatorics',ownerName:'Lior',device:true},
  ],'a',false,styles),railStyle);
  if (await leftToggle.getAttribute('aria-expanded') === 'false') await leftToggle.click();
  const switcher = page.locator('.desktop-nav-slot');
  const menu = page.locator('#manage-space');
  const [pickerBox,menuBox] = await Promise.all([switcher,menu].map(node => node.boundingBox()));
  assert.ok(pickerBox.x + pickerBox.width <= menuBox.x + 1 && pickerBox.y < menuBox.y + menuBox.height, 'Workspace picker and actions share the sidebar heading');
  assert.equal(await page.locator('#workspace-name').isVisible(),false);
  await menu.focus();
  await page.keyboard.press('Shift+Tab');
  assert.equal(await switcher.evaluate(el => el === document.activeElement),true);
  await page.keyboard.press('c');
  await page.waitForFunction(() => document.getElementById('sidebar').classList.contains('other-workspace'));
  assert.ok(!await page.evaluate(() => window.navigationEvents.some(message => message.action === 'switch')));
  await page.locator('#new-chat').click();
  await page.waitForFunction(() => window.navigationEvents.some(message => message.action === 'conversation' && message.value === 'b' && message.kind === 'new'));
  await resize(1100);
  assert.ok((await switcher.boundingBox()).width < 60, 'The workspace shortcuts return to a slim rail on desktop');
  await page.evaluate(() => sessionStorage.setItem('belltower.workspace.participant','Scientist'));
  await page.route(site+'/api/workspace',route => route.fulfill({json:{live:true,project_root:'/workspace'}}));
  await page.route(site+'/chats?*',route => route.fulfill({json:{sessions:[]}}));
  await page.route(site+'/connections',route => route.fulfill({json:{connections:[{id:'local',default_model:'lab/model'}]}}));
  await page.route(site+'/sessions',route => route.fulfill({status:400,json:{message:'The selected directory is unavailable.'}}));
  await page.goto(site+host);
  await page.locator('#new-chat').click();
  const nativeFolder = page.locator('#setup-directory');
  await nativeFolder.waitFor();
  assert.equal(await nativeFolder.inputValue(),'/workspace');
  await nativeFolder.fill('/workspace/Proofs/Lab');
  const submitted = page.waitForRequest(req => req.url() === site+'/sessions' && req.method() === 'POST');
  await page.locator('#submit-setup').click();
  assert.equal((await submitted).postDataJSON().project_root,'/workspace/Proofs/Lab');
  await page.locator('#setup-error').getByText('The selected directory is unavailable.').waitFor();
  assert.equal(await nativeFolder.inputValue(),'/workspace/Proofs/Lab');
  assert.deepEqual(errors,[]);
  console.log('Passed workspace, folder, members, default and pinned model, first send, retry, sidebar, DMs, account switching and narrow layout.');
} finally {
  await browser.close();
}
