// End-to-end browser checks with isolated, deterministic host responses.
// PLAYWRIGHT_MODULE and CHROME_EXECUTABLE may point at an existing installation.
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import {readFile} from 'node:fs/promises';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assets = new URL('../../crates/bt-web/src/workspace/', import.meta.url);
async function workspaceAsset(route, path) {
  const name = path === '/workspace.css' ? 'style.css' : path.slice('/workspace/'.length);
  assert.match(name, /^(?:[a-zA-Z0-9_.-]+|sather\/Sather-16\.svg)$/);
  const contentType = name.endsWith('.svg') ? 'image/svg+xml' : name.endsWith('.css') ? 'text/css'
    : name.endsWith('.woff2') ? 'font/woff2' : 'text/javascript';
  return route.fulfill({contentType, body:await readFile(new URL(name, assets))});
}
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
const plate = 'well,condition,count\nA01,Control,12\nA02,Control,14\nB01,Treated,19\nB02,Treated,23\n';
const audiences = new Map(), posts = [], roots = [], errors = [], invitations = [];
let mixedHistory = false;
let subject = owner, failFirstPost = true, chatGuest = false, personalMember = false;
const guestRequests = new Set(), invitedChats = new Set([labChat]);
const keyTarget = {kind:'model',id:'openrouter',provider:'openrouter',endpoint:'https://openrouter.ai/api/v1'};
let modelKey = {scope:'a'.repeat(64),kind:'model',id:'openrouter',label:'OpenRouter',configured:false,stored:false,writable:true,account_available:false,account_target:keyTarget};
let grants = 0;
let catalogRequests = 0, gatewayRegistered = false;
let duplicateName = false, textOnly = false, pending = [], exactCall, readiness = 'ready', peer, workspaceError;
let archives = [], labBranch = branch;
let limits = {folder_mib:8192,reserve_mib:1024};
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
    if (peer && path.startsWith('/connect/')) {
      if (path === host) return intercept.fulfill({contentType:'text/html',
        body:index.replace('/workspace/app.mjs','/connect/bootstrap.mjs')});
      if (path === '/connect/hosts/'+host.split('/')[2]) return peer === 'network' ? intercept.abort() : intercept.fulfill(peer);
      if (path === '/connect/desktop/account') return intercept.abort();
      if (path === '/connect/login/'+host.split('/')[2]) return intercept.fulfill({
        contentType:'text/html',body:`<script>location.replace('${host}')</script>`});
      if (path === '/connect/transport.mjs') return intercept.fulfill({contentType:'text/javascript',body:`
        export async function openWorkspaceSession() {
          const request = (path, init) => {
            // The routed transport returns the original 303 without browser redirects.
            if (path === '/join/'+'a'.repeat(43) && init.method === 'POST') {
              return new Response(null,{status:303,headers:{Location:'/workspace?space=${first}&task=${labChat}'}});
            }
            return fetch(path, {...init, headers:{...init?.headers, 'X-Fixture-Host':location.pathname}});
          };
          return {request, account:{name:${JSON.stringify(subject === owner ? 'Sina' : 'Lior')},subject:${JSON.stringify(subject)}}};
        }`});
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
    if (path === '/workspace.css' || path.startsWith('/workspace/')) return workspaceAsset(intercept,path);
    const route = req.headers()['x-fixture-host'];
    if (!sessions[route]) return intercept.fulfill({status:404});
    const members = [{subject:owner,name:'Sina'}, {subject:lior,name:'Lior'}];
    if (duplicateName) members.push({subject:'other-lior',name:'Lior'});
    if (path === '/api/invitations/preview' && chatGuest) {
      assert.equal(req.postDataJSON().token,'a'.repeat(43));
      return json({task:labChat,space:first,title:'Lab notes',owner:'Sina',host:'Atlas',people_only:false,guest_agent:true,guest_files:true});
    }
    if (path === '/api/workspace') {
      const space = url.searchParams.get('space') || first;
      if (space === first && route === host) members.push({subject:'alice',name:'Alice'});
      return json({live:true,host_folders:spaces.find(s => s.id === space)?.host_folders,sandbox:mixedHistory || chatGuest || personalMember,project_root:'/workspace',hosted:{
        manage_storage:subject===owner && !chatGuest && !textOnly,
        space, host_name:chatGuest ? 'Atlas' : undefined, host_owner:chatGuest ? {subject:owner,name:'Sina'} : undefined, chat_only:chatGuest, text_only:textOnly || chatGuest || personalMember, project_folders:!textOnly && !chatGuest && !personalMember, reasoning_levels:true, connection_id:"openrouter", spaces:spaces.filter(s => sessions[route][s.id] && (!chatGuest || s.id === first)).map(s => ({...s,chat_only:chatGuest,owner_name:chatGuest ? 'Folder creator' : 'Sina'})), account:{subject,name:subject === owner ? 'Sina Test' : 'Lior Test',can_manage_provider_keys:subject===owner}, members:chatGuest ? [] : members,
      }});
    }
    if (path === '/api/spaces/'+first+'/name' && req.method() === 'POST') {
      assert.equal(subject,owner);
      return json({name:req.postDataJSON().name});
    }
    if (path.startsWith('/api/spaces/'+first+'/chats/') && path.endsWith('/invite') && req.method() === 'POST') {
      invitations.push({route,space:first,chat:path.split('/')[5]});
      return json({url:site+route+'#invite='+'a'.repeat(43)+'&space='+first});
    }
    if (path === '/api/admin/credentials') return json({credentials:[modelKey]});
    if (path.startsWith('/api/admin/credentials/model/openrouter/')) {
      const action = path.split('/').at(-1);
      if (action !== 'test') {
        const configured = action === 'set' || action === 'allow';
        if (action === 'allow') {assert.deepEqual(req.postDataJSON(),{if_scope:modelKey.scope}); grants++;}
        if (action === 'set') assert.equal(req.postDataJSON().key,'fixture-model-key');
        modelKey = {...modelKey,configured,stored:configured,account_available:configured,account:configured ? 'https://orcid.org/'+owner : null};
        readiness = configured ? 'ready' : 'missing_auth';
      }
      return json({credential:modelKey,tested:action === 'test'});
    }
    const [, w, space, part, id, action] = path.split('/');
    const chats = sessions[route][space];
    if (w !== 'w' || !chats) return intercept.fulfill({status:404});
    if (part === 'storage') {
      assert.equal(subject,owner);
      if (req.method()==='POST') limits=req.postDataJSON();
      return json({limits,used_bytes:104857600,free_bytes:8589934592});
    }
    if (textOnly) {
      const endpoint = part === 'sessions' && id ? path.split('/').slice(5).join('/') : part;
      guestRequests.add(req.method()+' '+endpoint);
    }
    if (part === 'chats' && workspaceError) return intercept.fulfill({status:503,contentType:'text/plain',body:workspaceError});
    if (part === 'chats') {
      if (chatGuest || personalMember) {
        const rows = chats.filter(chat => personalMember || invitedChats.has(chat.session_id))
          .map(({project_root,...chat}) => invitedChats.has(chat.session_id)
            ? {...chat,guest_files:project_root !== '/no-files',
                guest_agent:project_root !== '/no-files' && !chat.people_only} : chat);
        return json({sessions:rows,members:personalMember ? members : [],incoming:{}});
      }
      if (space === first && route === host) members.push({subject:'alice',name:'Alice'});
      return json({sessions:chats.map(chat => ({updated_at:space === first ? '2026-12-01' : '2026-12-03',...chat})),
        members,incoming:{},direct_incoming:{},direct_updated:{[lior]:'2026-12-02'}});
    }
    if (part === 'connections') return json({connections:[{id:'openrouter',default_model:'lab/default'},
      ...(gatewayRegistered && subject === owner ? [{id:'Janelia',default_model:'lab/managed'}] : [])]});
    if (part === 'models') {
      if (path.endsWith('/connections/Janelia')) return json({connections:[{provider:'openai-compatible',
        default_model:'lab/managed',probe_ready:true,models:[{model_id:'lab/managed'}]}]});
      if (path.endsWith('/endpoints')) {
        if (readiness === 'missing_auth') return intercept.fulfill({status:403});
        return json({endpoints:[{provider:'Test provider',tag:'test-provider',supported_parameters:['reasoning']}]});
      }
      catalogRequests++;
      return json({connections:[{provider:'openrouter',default_model:'lab/default',probe_ready:readiness==='ready',readiness_state:readiness,
        models:[{model_id:'lab/default'}, {model_id:'lab/alternate'}]}]});
    }
    if (part === 'projects') {
      if (route === clone) return intercept.fulfill({status:503,json:{message:'The workspace folder is unavailable.'}});
      const folder = url.searchParams.get('path');
      return json({folders:folder ? [] : ['Proofs','Raw data'],after:null});
    }
    if (part === 'direct') return json({session_id:'human-dm',branch_id:branch,archives});
    if (id === 'earlier-dm' && space === second && path.endsWith('/chat/window')) {
      return json({events:[],context:[],older:null,cursor:0});
    }
    if (part === 'sessions' && !id) {
      const data = req.postDataJSON(), root = session(randomUUID(),data.display_name);
      root.project_root = data.project ? '/workspace/'+data.project : '/workspace';
      root.model_id = data.model_id;
      root.people_only = Boolean(data.people_only);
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
    const activeBranch = id === labChat ? labBranch : branch;
    if (action === 'location') return json({root_session_id:id,active_branch_id:activeBranch});
    if (action === 'workflow') return json({inspection:{nodes:[{session:selected,active_branch_id:activeBranch,runtime_state:'Idle'}]}});
    if (action === 'task-usage') {
      const sampleReply = pending.some(e => e.payload.MessageAppended?.message.role === 'Assistant');
      const usage = sampleReply
        ? {calls:1,tokens:486,tool_calls:2,turn_duration_ms:8200,models:['lab/default'],cost:{settled_calls:1,usd:'0.0123'}}
        : {calls:0,tokens:0,tool_calls:0,turn_duration_ms:0,models:[]};
      if (textOnly && !sampleReply) {
        const child = {calls:1,tokens:42,tool_calls:1,turn_duration_ms:1500,models:['lab/child'],cost:{pending_calls:1}};
        return json({root_session_id:id,total:child,sessions:[{session_id:id,usage},{session_id:'helper',usage:child}]});
      }
      return json({root_session_id:id,total:usage,sessions:[{session_id:id,usage}]});
    }
    if (action === 'audience') {
      const ids = audiences.get(id);
      return json({readers:chatGuest ? members.slice(0,2) : ids ? members.filter(m => ids.includes(m.subject) || m.subject === subject) : null});
    }
    if (action === 'directory') {
      const name = selected?.project_root === '/workspace/Proofs' ? 'Proof.lean' : file(route,space);
      const folder = url.searchParams.get('path');
      const entries = folder === 'Notes' ? ['Protocol.txt'] : name === 'plate.csv' ? [name,'Notes/'] : [name];
      return json({entries,more:false});
    }
    if (action === 'file' && url.searchParams.get('path') === 'Notes/Protocol.txt') return intercept.fulfill({body:'Count each well once.'});
    if (action === 'file' && url.searchParams.get('path') === 'plate.csv') return intercept.fulfill({contentType:'text/csv',body:plate});
    if (path.endsWith('/chat/search')) {
      const query = url.searchParams.get('q');
      const results = pending.flatMap(event => {
        const text = event.payload.MessageAppended?.message.parts[0]?.Text?.text;
        return text?.includes(query) ? [{event_id:event.event_id,seq_id:event.seq_id,snippet:text}] : [];
      });
      return json({results,older:null});
    }
    if (exactCall && path.endsWith('/chat/events/'+exactCall.event_id)) return json(exactCall);
    if (path.endsWith('/chat/window')) return json({events:[],context:pending,older:null,cursor:pending.at(-1)?.seq_id ?? 0});
    if (path.endsWith('/events/stream')) {
      if (peer?.status === 401) return intercept.abort();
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
    if (new URL(page.url()).pathname === route) {
      await page.locator('#draft-project').click();
      const locations = page.locator('#draft-project-dialog #draft-environment');
      await locations.getByRole('button',{name:spaces.find(s => s.id === space).name,exact:true}).click();
    } else {
      await page.getByLabel('Choose host',{exact:true}).selectOption(workspace(route,space));
    }
    await page.waitForURL(site+workspace(route,space)+'#new-chat');
  };
  async function checkFiles(name) {
    await page.locator('#app').waitFor({state:'visible'});
    if (!(await page.locator('#details').isVisible())) await page.locator('#show-details').click();
    const launch = page.locator('#browser-home [data-page=files]');
    const fileRoot = page.locator('#file-root');
    if (await fileRoot.isVisible()) await fileRoot.click();
    else {
      if (!(await launch.isVisible())) await page.locator('#new-tab').click();
      await launch.click();
    }
    await page.locator('.file-link').getByText(name,{exact:true}).waitFor();
  }
  for (const [failure, message] of [
    ['network', 'OpenSci could not look up the host.'],
    [{status:503,json:{code:'host_offline'}}, 'This host is offline.'],
    [{status:503,contentType:'text/plain',body:'OpenSci unavailable'}, 'OpenSci could not look up the host.'],
    [{status:404}, 'This host is not enrolled.'],
    [{status:401}, 'Sign in to connect to this host.'],
  ]) {
    peer = failure;
    await page.goto(site+host);
    await page.locator('#loading').getByText(message,{exact:false}).waitFor();
  }
  peer = {json:{connection:'active'}};
  let attempts = 0;
  const initialChats = '**/w/*/chats?activity_for=*';
  await page.route(initialChats, route => { attempts++; return route.fulfill({status:401}); });
  await open(host,first,labChat);
  await page.locator('#loading').getByRole('button',{name:'Retry'}).waitFor();
  assert.equal(await page.locator('#loading a').getAttribute('href'),'/connect/account');
  await page.unroute(initialChats);
  assert.equal(attempts,1,'An unauthorized first listing must not loop');
  peer = null;
  workspaceError = 'This host couldn’t prepare an isolated folder. Retry or use another host.';
  await open(host,first,labChat);
  await page.locator('#loading').getByText(workspaceError,{exact:true}).waitFor();
  workspaceError = null;
  await page.locator('#loading').getByRole('button',{name:'Retry',exact:true}).click();
  await page.locator('#app').waitFor({state:'visible'});
  await page.goto('about:blank');
  // Browser history can return to a document first created at #new-chat.
  await open(host,first,labChat);
  await page.locator('#new-chat').click();
  const firstMessage = page.locator('#draft-input');
  const firstBox = await firstMessage.boundingBox();
  assert.ok(firstBox.y > page.viewportSize().height*0.65, 'The draft stays at the bottom');
  for (const control of ['#draft-destination','#draft-project','#draft-audience']) {
    await page.locator(control).waitFor();
    const box = await page.locator(control).boundingBox();
    assert.ok(box.y < firstBox.y && box.y > firstBox.y-100,control+' is on the composer');
  }
  assert.equal(await page.locator('#draft-environment').isVisible(),false);
  await page.locator('#draft-project').click();
  await page.locator('#draft-environment').getByRole('button',{name:'New isolated folder…'}).click();
  await page.locator('#spaces-dialog #space-name').waitFor();
  await page.keyboard.press('Escape');
  await firstMessage.fill('/');
  if (process.env.BT_COMMANDS_SCREENSHOT) await page.screenshot({path:process.env.BT_COMMANDS_SCREENSHOT});
  await firstMessage.press('ArrowDown');
  await firstMessage.press('ArrowUp');
  await firstMessage.press('Escape');
  assert.equal(await firstMessage.inputValue(),'/');
  assert.equal(await page.locator('.commands:visible').count(),0);
  await firstMessage.fill('/mod');
  await page.getByRole('option',{name:/Select model/}).waitFor();
  await firstMessage.press('Enter');
  await page.locator('#model-list .model-option').first().waitFor();
  await page.keyboard.press('Escape');
  assert.equal(await firstMessage.inputValue(),'');
  await firstMessage.fill('/tmp/input.csv');
  assert.equal(await page.locator('.commands:visible').count(),0);
  await firstMessage.fill('Keep this draft through Settings');
  await page.locator('#draft-attach').click();
  await page.locator('.compose-menu').getByText('Attach image').waitFor();
  await page.keyboard.press('Escape');
  assert.equal(await firstMessage.inputValue(),'Keep this draft through Settings');
  await page.locator('#settings').click();
  await page.locator('.settings-nav a[href="#settings/workspaces"]').click();
  await page.locator('#storage-limit').waitFor();
  assert.equal(await page.locator('#storage-limit').inputValue(),'8192');
  await page.locator('#storage-limit').fill('100');
  await page.locator('#save-storage').click();
  await page.getByText(/Writes paused/).waitFor();
  await page.locator('#storage-limit').fill('4096');
  await page.locator('#save-storage').click();
  await page.getByText('Limits saved.').waitFor();
  assert.deepEqual(limits,{folder_mib:4096,reserve_mib:1024});
  await page.locator('.settings-nav a[href="#settings/keys"]').click();
  await page.reload();
  await page.locator('#settings-keys').waitFor();
  for (const panel of ['#sidebar','#tray-controls','#details','#chat-draft']) {
    assert.equal(await page.locator(panel).isVisible(),false,'Settings replaces '+panel);
  }
  assert.equal(await page.locator('#settings-keys a[target]').count(),0);
  await page.setViewportSize({width:390,height:740});
  assert.ok(await page.locator('#settings-filter').isVisible());
  assert.ok(await page.locator('#settings-keys').isVisible());
  assert.ok(await page.locator('#settings-page').evaluate(p => p.scrollWidth <= p.clientWidth));
  await page.setViewportSize({width:1280,height:800});
  await page.locator('#leave-settings').click();
  await page.locator('#draft-input').waitFor();
  assert.equal(await page.locator('#draft-input').inputValue(),'Keep this draft through Settings');
  await page.locator('#draft-input').fill('');
  await choose(host,second);
  await page.goBack();
  await page.locator('#draft-input').waitFor();
  await page.goBack();
  await page.locator('#title').getByText('Lab notes').waitFor();
  assert.equal(page.url(),site+workspace(host,first)+'&task='+labChat);
  await page.goto('about:blank');
  const approve = {ToolApprovalRequested:{call_id:'observe',tool_name:'read'}};
  const ask = {ToolCallRequested:{call_id:'question',tool_name:'ask',arguments:{question:'Which sample?'}}};
  const turn = randomUUID();
  const history = (...payloads) => payloads.map((payload,i) => ({event_id:randomUUID(),seq_id:i+1,
    session_id:labChat,branch_id:branch,turn_id:turn,occurred_at:[2026,1,0,0,0,0,0,0,0],payload}));
  // Starting a private conversation neither creates a project nor publishes a draft.
  await page.goto(site+workspace(host,first)+'#new-chat');
  const messageSomeone = page.getByRole('button',{name:'Message someone',exact:true});
  const findPerson = page.getByRole('searchbox',{name:'Find a person'});
  await page.locator('#notifications').click();
  await page.locator('#notification-list').waitFor();
  await messageSomeone.click();
  await findPerson.waitFor();
  assert.ok(await findPerson.evaluate(field => field.matches(':focus')));
  assert.equal(await page.locator('#notification-list').isVisible(),false);
  await findPerson.press('Escape');
  assert.ok(await messageSomeone.evaluate(button => button.matches(':focus')));
  await page.setViewportSize({width:390,height:740});
  await page.locator('#sidebar').waitFor({state:'hidden'});
  await messageSomeone.focus();
  await messageSomeone.press('Enter');
  await findPerson.waitFor();
  assert.ok(await findPerson.evaluate(field => field.matches(':focus')));
  await findPerson.press('Escape');
  await messageSomeone.waitFor();
  assert.ok(await messageSomeone.evaluate(button => button.matches(':focus')));
  await messageSomeone.press('Enter');
  await findPerson.fill('Saved');
  await page.getByRole('button',{name:/^Saved messages · Host/}).click();
  await page.locator('#direct-title').getByText('Saved messages').waitFor();
  await page.setViewportSize({width:1280,height:800});
  assert.equal(await page.locator('#direct-share').isVisible(),false);
  assert.equal(await page.locator('#show-details').isVisible(),false);
  assert.equal(await page.locator('#chats').getByText('Saved messages').count(),0);
  await page.locator('#direct-input').fill('Private reminder');
  const dmRequests = [];
  const observeDm = req => {
    const url = new URL(req.url());
    if (url.pathname.startsWith('/w/')) dmRequests.push(url);
  };
  page.on('request',observeDm);
  await page.goto(site+workspace(host,second)+'#dm/'+owner);
  await page.locator('#direct-input').waitFor();
  assert.equal(await page.locator('#direct-input').inputValue(),'Private reminder');
  await page.locator('#direct-input').fill('');
  archives = [{space:second,session_id:'earlier-dm',name:'Combinatorics'}];
  await page.goto(site+workspace(host,first)+'#dm/'+lior);
  const historyPicker = page.locator('#direct-history');
  await historyPicker.waitFor();
  page.off('request',observeDm);
  assert.ok(dmRequests.some(url => url.pathname.endsWith('/direct')));
  assert.ok(dmRequests.every(url => url.searchParams.get('view') === 'directory' ||
    url.pathname.endsWith('/direct') || url.pathname.includes('/sessions/human-dm/')),
    'DM navigation must not start a project or load its model');
  await page.locator('#direct-input').fill('Private question');
  await historyPicker.selectOption('earlier-dm');
  await page.locator('#direct-status').getByText(/Read only/).waitFor();
  assert.equal(await page.locator('#direct-send').isVisible(),false);
  await historyPicker.selectOption('');
  assert.equal(await page.locator('#direct-input').inputValue(),'Private question');
  await page.setViewportSize({width:390,height:740});
  await page.locator('#direct-title').waitFor();
  assert.ok((await page.locator('#direct-title').boundingBox()).width > 20);
  await historyPicker.waitFor();
  await page.locator('#dm-workspace-label').waitFor();
  await page.setViewportSize({width:1280,height:800});
  await page.locator('#direct-share').click();
  await page.locator('#draft-project-dialog').waitFor();
  await page.locator('#draft-environment .locked-folder').first().waitFor();
  await page.locator('#draft-project-dialog').getByRole('button',{name:'Use this folder'}).click();
  assert.equal(await page.locator('#draft-input').inputValue(),'');
  assert.equal(await page.locator('#draft-audience').getAttribute('title'),'You, Lior');
  assert.equal(roots.length,0);
  assert.equal(posts.length,0);
  archives = [];
  await page.evaluate(() => sessionStorage.clear());
  await page.goto('about:blank');
  for (const guest of [true,false]) {
    textOnly = guest;
    subject = 'alice';
    sessions[host][first][0].model_id = 'lab/default';
    // The old tool event can remain cached when a child leaves the active view.
    // A newer approval must allow inspection beyond the truncated preview.
    const prefix = 'subdir/'.repeat(40);
    [exactCall] = history({ToolCallRequested:{call_id:'observe',tool_name:'read',arguments:{path:prefix+'current.csv'}}});
    exactCall.seq_id = 3;
    pending = history({TurnStarted:{turn_id:turn}},
      {ToolCallRequested:{call_id:'observe',tool_name:'read',arguments:{path:'old.csv'}}},
      {ToolApprovalRequested:{...approve.ToolApprovalRequested,snapshot:{redacted_arguments_preview:{path:prefix.slice(0,240)+'...'}}}});
    pending[2].seq_id = 4;
    pending[2].attributes = {'tool.request_event_id':exactCall.event_id};
    assert.equal(pending[1].turn_id, pending[2].turn_id);
    await open(host,first,labChat);
    const actions = page.locator('#live-actions');
    await actions.waitFor();
    if (guest) {
      await actions.getByText('Waiting for the host owner to review the tool request.').waitFor();
      assert.equal(await actions.getByRole('button').count(),0);
      const model = page.getByRole('button',{name:'Model: openrouter · lab/default'});
      assert.equal(await model.isDisabled(),true);
      // The same live turn and measured usage give full collaborators Stop and Limits.
      await page.locator('#agent-activity').getByText('Awaiting approval').waitFor();
      await page.locator('#session-usage').click();
      await page.locator('#usage-details').waitFor();
      assert.match(await page.locator('#usage-cost').innerText(),/charge pending/);
      assert.doesNotMatch(await page.locator('#usage-price').innerText(),/charge pending/);
      assert.equal(await page.locator('#sessions,.agent-tab').count(),0);
      assert.ok(await page.locator('#composer .chat-context').evaluate(row =>
        row.scrollWidth <= row.clientWidth && row.getBoundingClientRect().height < 55));
      assert.match(await page.locator('#usage-sessions').innerText(),/Subagent\s+1 tool call · 42 tokens/);
      assert.match(await page.locator('#usage-subagents').innerText(),/1 subagent/);
      for (const id of ['stop-turn','edit-budget','add-agent']) assert.equal(await page.locator('#'+id).isVisible(),false,id);
      assert.equal(await page.locator('#chat-folder').isDisabled(),true);
      if (!(await page.locator('#details').isVisible())) await page.locator('#show-details').click();
      assert.equal(await page.locator('#file-address').isVisible(),false);
      for (const selector of ['[data-page=files]','[data-page=terminal]'])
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
      await actions.getByRole('button',{name:'Review tool request',exact:true}).click();
      await actions.getByRole('button',{name:'Tool request',exact:true}).click();
      assert.match(await page.locator('#inspector-body').innerText(),/current\.csv/);
      await page.keyboard.press('Escape');
      const approval = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith('/'+labChat+'/approve'));
      await actions.getByRole('button',{name:'Approve once'}).click();
      const decision = (await approval).postDataJSON();
      assert.equal(decision.request_seq,pending[2].seq_id);
      assert.equal(decision.decision.Approved.decided_by,subject);
      assert.equal(decision.automatic_for_chat,false);
      await actions.getByRole('button',{name:'Deny',exact:true}).waitFor();
      await page.locator('#stop-turn').waitFor();
      await page.locator('#session-usage').click();
      await page.locator('#edit-budget').waitFor();
    }
    delete sessions[host][first][0].model_id;
    pending = history(ask,{TurnFinished:{status:'awaiting_input'}});
    await open(host,first,labChat);
    if (guest) {
      await actions.getByText('Waiting for the host owner to answer the agent’s question.').waitFor();
      assert.equal(await actions.getByRole('textbox').count(),0);
      assert.equal(await page.locator('#change-model').isVisible(),false);
      await page.locator('#chats').getByRole('button',{name:'Direct message with Lior · Host aaaaaaaa',exact:true}).click();
      await page.locator('#direct-input').fill('Separate note');
      await page.waitForFunction(() => !document.getElementById("direct-send").disabled);
      const direct = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/human-dm/chat'));
      await page.locator('#direct-input').press('Enter'); await direct;
      assert.equal(await page.locator('#direct-export').isVisible(),false);
      // Check the requests the guest made, including background refreshes and keyboard actions.
      assert.deepEqual([...guestRequests].sort(),
        ['GET audience','GET chat/window','GET chats','GET events/stream','GET location','GET task-usage','GET workflow','POST chat','POST direct'].sort());

    } else {
      await actions.getByRole('textbox',{name:'Which sample?'}).fill('C7');
      const answer = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith('/'+labChat+'/answer'));
      await actions.getByRole('button',{name:'Answer',exact:true}).click();
      assert.deepEqual((await answer).postDataJSON(),{call_id:'question',request_seq:pending[0].seq_id,participant:subject,response:'C7'});
    }
  }
  // An authentication refusal leaves the conversation in place. Only the
  // host owner can manage its key. No recovery action should post a message.
  pending = history({TurnStarted:{turn_id:turn}},
    {SessionError:{code:'provider_authentication',message:'The model provider’s API key expired (401). The host owner needs to replace it before the agent can reply.'}},
    {TurnFinished:{status:'failed',finish_reason:'provider_authentication'}});
  const postCount = posts.length;
  for (const person of ['alice',owner]) {
    subject = person;
    await open(host,first,labChat);
    const thread = page.locator('#thread');
    await thread.getByText(/API key expired/).waitFor();
    await thread.getByText(/Agent stopped/).waitFor();
    await thread.getByRole('button',{name:'Choose provider'}).waitFor();
    assert.equal(await thread.getByRole('button',{name:'Continue'}).count(),0);
    const manage = thread.getByRole('button',{name:'Manage API keys'});
    if (person === owner) {
      await manage.click();
      await page.locator('#settings-keys').waitFor();
      await page.locator('#leave-settings').click();
      await thread.getByText(/API key expired/).waitFor();
    } else assert.equal(await manage.count(),0);
  }
  assert.equal(posts.length,postCount);
  pending = [];
  readiness = 'missing_auth';
  await open(host,first,labChat);
  await page.locator('#change-model').click();
  await page.locator('#model-readiness').getByRole('button',{name:'Manage API keys'}).click();
  await page.locator('#settings-keys').waitFor();
  await page.locator('#leave-settings').click();
  await page.locator('#change-model').waitFor();
  const keyCommands = page.getByRole('table',{name:'API keys'}).locator('tbody[data-kind=model]');
  async function openModelSettings() {
    await page.locator('#settings').click();
    await page.getByRole('link',{name:'API keys',exact:true}).click();
  }
  async function saveFixtureKey(label) {
    await openModelSettings();
    await keyCommands.getByRole('cell',{name:'LLM',exact:true}).waitFor();
    await keyCommands.getByRole('button',{name:label,exact:true}).click();
    await keyCommands.getByRole('textbox',{name:'API key for OpenRouter'}).fill('fixture-model-key');
    await keyCommands.getByRole('button',{name:'Save in OpenSci'}).click();
    await keyCommands.getByText('Key saved.',{exact:true}).waitFor();
    await page.locator('#leave-settings').click();
  }
  async function openReadyPicker() {
    await page.locator('#change-model').click();
    await page.locator('#model-list').getByText('lab/default',{exact:true}).waitFor();
    assert.equal(await page.locator('#model-readiness').isVisible(),false);
  }

  const effort = page.locator('#chat-reasoning select');
  assert.ok(await effort.isDisabled());
  await saveFixtureKey('Add key');
  await page.locator('#chat-reasoning select:enabled').waitFor();
  await openReadyPicker();
  await page.locator('#close-model').click();
  const warmCatalogRequests = catalogRequests;
  await openModelSettings();
  await keyCommands.getByRole('button',{name:'Test',exact:true}).click();
  await keyCommands.getByText('Connection verified.',{exact:true}).waitFor();
  await page.locator('#leave-settings').click();
  await openReadyPicker();
  assert.equal(catalogRequests,warmCatalogRequests,'Testing an existing key keeps ready discovery cached');
  await page.locator('#close-model').click();

  // Hold a successful route lookup across removal of the key that started it.
  let lateRoute;
  await page.route('**/endpoints?*', route => { lateRoute = route; }, {times:1});
  await saveFixtureKey('Replace key');
  assert.equal(catalogRequests,warmCatalogRequests,'Saving settings leaves discovery lazy');
  await openReadyPicker();
  assert.equal(catalogRequests,warmCatalogRequests+1,'A replaced credential refreshes discovery');
  await page.locator('#close-model').click();
  await openModelSettings();
  await keyCommands.getByRole('button',{name:'Remove',exact:true}).click();
  await keyCommands.getByRole('button',{name:'Remove key',exact:true}).click();
  await keyCommands.getByText('Stored key removed.',{exact:true}).waitFor();
  await page.locator('#leave-settings').click();
  await page.locator('#chat-reasoning select:disabled').waitFor();
  await lateRoute.fulfill({json:{endpoints:[{supported_parameters:['reasoning']}]}});
  await page.locator('#change-model').click();
  await page.locator('#model-readiness').getByRole('button',{name:'Manage API keys'}).waitFor();
  await page.locator('#close-model').click();
  assert.ok(await effort.isDisabled(),'The old route must not re-enable reasoning after key removal');

  await page.locator('#new-chat').click();
  await page.locator('#draft-reasoning select:disabled').waitFor();
  assert.equal(grants,0);
  await openModelSettings();
  assert.equal(await keyCommands.getByText(/Allow on/).count(),0);
  let releaseWrite;
  const delayedWrite = new Promise(resolve => { releaseWrite = resolve; });
  await page.route('**/api/admin/credentials/model/openrouter/set',releaseWrite,{times:1});
  await keyCommands.getByRole('button',{name:'Add key'}).click();
  await keyCommands.getByLabel('API key for OpenRouter').fill('fixture-model-key');
  await keyCommands.getByRole('button',{name:'Save in OpenSci'}).click();
  const writing = await delayedWrite;
  await page.locator('.settings-nav a[href="#settings/general"]').click();
  await page.locator('.settings-nav a[href="#settings/keys"]').click();
  await keyCommands.getByText('Add key').waitFor();
  await writing.fallback();
  await keyCommands.getByText('OpenSci',{exact:true}).waitFor();
  assert.equal(grants,0);
  await page.locator('#leave-settings').click();
  await page.locator('#draft-reasoning select:enabled').waitFor();
  await page.goBack();
  await page.locator('#chat-reasoning select:enabled').waitFor();
  await page.locator('#change-model').click();
  await page.locator('#model-list').getByText('lab/default',{exact:true}).waitFor();
  assert.equal(await page.locator('#model-readiness').isVisible(),false);
  const modelDialog = page.locator('#model-dialog'), modelSearch = page.locator('#model-search');
  assert.ok((await modelDialog.boundingBox()).width <= 355);
  if (process.env.BT_MODEL_SCREENSHOT) await page.screenshot({path:process.env.BT_MODEL_SCREENSHOT});
  assert.ok(await modelSearch.evaluate(el => el === document.activeElement));
  assert.equal(await page.locator('#model-list [aria-current="true"]').textContent(),'lab/default');
  await modelSearch.fill('alternate');
  await modelSearch.press('Enter');
  await page.locator('#model-endpoints').getByRole('button',{name:/Test provider/}).waitFor();
  await page.keyboard.press('Escape');
  assert.equal(await modelDialog.isVisible(),false);
  await page.locator('#change-model').click();
  await page.getByRole('button',{name:'Compare models and routes…'}).click();
  await page.locator('#model-list table').waitFor();
  assert.ok((await modelDialog.boundingBox()).width > 355);
  await page.keyboard.press('Escape');
  const message = (role,participant,text) => ({MessageAppended:{message:{role,participant,parts:[{Text:{text}}]}}});
  // Observe two children, then a new nested agent, without visiting any of them.
  {
    const children = ['Count', 'Check'].map(name => ({...session(randomUUID(),name),parent_session_id:labChat}));
    const [a,b] = children.map(s => s.session_id);
    const nested = randomUUID();
    const windows = [], subscriptions = [];
    const events = history(message('Assistant','Agent','Counted the rows.'),
      message('Assistant','Agent','Checked the labels.'),
      {SessionQueuedMessageEnqueued:message('User',owner,'Check the controls next.').MessageAppended},
      {SessionSpawned:{child_session_id:nested,objective:'Review labels'}},
      {CompletionChunk:{llm_call_ordinal:1,deltas:[{AppendText:{text:'Reviewing the sample labels'}}]}});
    const frames = events.map((event,i) =>
      'data: '+JSON.stringify({data:{...event,session_id:[a,b,b,a,nested][i]}})+'\n\n');
    const routes = '**/sessions/**';
    await page.route(routes, async route => {
      const url = new URL(route.request().url());
      const [,id,action] = url.pathname.match(/\/sessions\/([^/]+)\/(.*)/) ?? [];
      if (id === labChat && action === 'workflow') {
        const nodes = [sessions[host][first].find(s => s.session_id === id),...children]
          .map(session => ({session,active_branch_id:branch,runtime_state:'Idle'}));
        return route.fulfill({json:{inspection:{nodes}}});
      }
      if ([a,b,nested].includes(id) && action === 'chat/window') {
        windows.push(id);
        return route.fulfill({json:{events:[],context:[],older:null,cursor:0}});
      }
      if (id === labChat && action === 'subagents/stream') {
        subscriptions.push(Object.fromEntries(url.searchParams));
        if (subscriptions.length === 2) children.push({...session(nested,'Review'),parent_session_id:a});
        const body = subscriptions.length === 1 ? frames.slice(0,3).join('')
          : url.searchParams.has(nested) ? frames[4] : frames[3];
        return route.fulfill({contentType:'text/event-stream',body});
      }
      return route.fallback();
    });
    // Close the streams and verify the nested agent's first chunk was consumed before selection.
    const resumed = page.waitForResponse(res => res.url().includes('/subagents/stream?') && new URL(res.url()).searchParams.get(nested) === '5');
    await open(host,first,labChat);
    await page.locator('#session-usage').click();
    await page.locator('#usage-subagents').click();
    await resumed;
    assert.deepEqual(subscriptions[0],{[a]:'0',[b]:'0'});
    assert.deepEqual(subscriptions[1],{[a]:'1',[b]:'3'});
    assert.deepEqual(subscriptions.find(row => nested in row),{[a]:'4',[b]:'3',[nested]:'0'});
    await page.locator('#agent-tree [data-id="'+a+'"]').click();
    await page.locator('#thread').getByText('Counted the rows.').waitFor();
    await page.locator('#agent-tree [data-id="'+b+'"]').click();
    await page.locator('#thread').getByText('Checked the labels.').waitFor();
    const queued = page.locator('#thread .message.user').filter({hasText:'Check the controls next.'});
    await queued.getByText('Queued',{exact:true}).waitFor();
    await page.locator('#agent-tree [data-id="'+nested+'"]').click();
    await page.locator('#thread [data-streaming]').getByText('Reviewing the sample labels').waitFor();
    assert.deepEqual(windows.sort(), [a,b,nested].sort());
    await page.goto('about:blank');
    await page.unroute(routes);
  }
  const read = (path,content) => [
    {ToolCallRequested:{call_id:path,tool_name:'read',arguments:{path}}},
    {ToolExecutionFinished:{call_id:path,result:{is_error:false,output:{content}}}},
  ];
  pending = history(message('User',owner,'How do the counts compare across the two conditions?'),
    {TurnStarted:{turn_id:turn}},...read('plate.csv',plate),...read('protocol.md','Count each well once.'),
    message('Assistant','Agent','The control wells averaged **13 counts** and the treated wells averaged **21 counts**. Both treated wells had higher counts than either control.'),
    {TurnFinished:{status:'completed'}});
  const linked = {...session(randomUUID(),'Linked execution'),account_task:true,updated_at:'2026-12-04'};
  sessions[host][first].push(linked);
  await open(host,first,labChat);
  await page.locator('#title').getByText('Lab notes').waitFor();
  await page.locator('.message.user .message-meta').getByText('Sina Test',{exact:true}).waitFor();
  const chatList = page.locator('#chats');
  const sibling = chatList.getByRole('button',{name:'Lab notes · Combinatorics',exact:true});
  await sibling.waitFor();
  assert.equal(await chatList.getByRole('button',{name:/^(Unpin|Pin) /}).count(),0);
  const leading = await chatList.locator('.line').evaluateAll(rows => rows.slice(0,3).map(row => row.dataset.label));
  assert.deepEqual(leading,['Lab notes — Combinatorics','Direct message with Lior — Host aaaaaaaa','Lab notes — Assay']);
  assert.equal(await chatList.getByRole('button',{name:/^Direct message with Lior/}).count(),1);
  assert.equal(await chatList.getByText('Saved messages').count(),0,'An empty self-DM is not a recent chat');
  await chatList.getByRole('button',{name:'Find a chat'}).click();
  const peopleSearch = chatList.getByRole('searchbox');
  await peopleSearch.fill('Agent task');
  await chatList.getByText('Linked execution',{exact:true}).waitFor();
  sessions[host][first].splice(sessions[host][first].indexOf(linked),1);
  await peopleSearch.fill('Lior');
  assert.equal(await chatList.getByRole('button',{name:/^Direct message with Lior/}).count(),1);
  await peopleSearch.fill('Saved');
  assert.equal(await chatList.getByText('Saved messages').count(),1);
  await peopleSearch.press('Escape');
  await chatList.locator('.chat-item[aria-current]').hover();
  const preview = chatList.getByRole('tooltip');
  await preview.waitFor();
  assert.deepEqual(await preview.locator('span').allTextContents(), ['Lab notes','Chat folder','Assay · Hosted by you']);
  assert.ok(await preview.locator('time').innerText());
  assert.equal(await chatList.locator('.line>.globe').evaluateAll(icons => new Set(icons.map(i=>i.style.color)).size),1);
  if (process.env.BT_HOVER_SCREENSHOT) await page.screenshot({path:process.env.BT_HOVER_SCREENSHOT});
  await page.keyboard.press('Escape');
  await preview.waitFor({state:'hidden'});
  await sibling.click();
  await page.waitForURL(site+workspace(host,second)+'&task='+otherChat);
  await checkFiles('coefficients.txt');
  assert.deepEqual(await chatList.locator('.line').evaluateAll(rows => rows.slice(0,3).map(row => row.dataset.label)), leading,
    'Opening another conversation does not constitute activity');
  await chatList.getByRole('button',{name:'Direct message with Lior · Host aaaaaaaa',exact:true}).click();
  await page.waitForURL(site+workspace(host,second)+'#dm/'+lior);
  await page.locator('#direct-input').waitFor();
  await open(host,first,labChat);
  await chatList.locator('[data-id="'+labChat+'"] .chat-more').click();
  await page.getByRole('button',{name:'Search this session',exact:true}).click();
  const sessionSearch = page.getByRole('searchbox',{name:'Search this session'});
  await sessionSearch.fill('counts compare');
  const searchHit = page.getByRole('button',{name:'How do the counts compare across the two conditions?',exact:true});
  await searchHit.click();
  await page.locator('#thread .current-match').waitFor();
  await sessionSearch.press('Escape');
  await page.locator('#title').getByText('Lab notes',{exact:true}).waitFor();
  const steps = page.locator('#thread .activity').filter({hasText:'Read 2 files'});
  await steps.locator(':scope > summary').click();
  const toolRows = steps.locator('.tool');
  await toolRows.first().waitFor();
  assert.equal(await toolRows.count(),2);
  assert.equal(await toolRows.locator('pre').count(),0,'Opening the group only materializes the step headings');
  const plateStep = toolRows.filter({hasText:'Read plate.csv'});
  await plateStep.locator(':scope > summary').click();
  await plateStep.getByText(plate.trim(),{exact:false}).waitFor();
  assert.equal(await toolRows.nth(1).getAttribute('open'),null);
  await plateStep.locator(':scope > summary').click();
  await checkFiles('plate.csv');
  const entries = page.locator('#project-files .file-link');
  const fileTabs = page.locator('#file-tabs .file-tab');
  const previousFile = page.locator('#file-back'), nextFile = page.locator('#file-forward');
  const fileAddress = page.getByLabel('File path',{exact:true});
  assert.deepEqual(await entries.allTextContents(),['Notes','plate.csv']);
  assert.equal(await page.locator('#upload-file').isVisible(),true);
  await page.getByRole('button',{name:'Expand Notes'}).click();
  await entries.getByText('Protocol.txt').waitFor();
  assert.equal(await entries.getByText('plate.csv').isVisible(),true,'Expanding keeps siblings in view');
  await page.getByRole('button',{name:'Collapse Notes'}).click();
  await previousFile.click();
  await page.locator('#browser-home').waitFor();
  await nextFile.click();
  await entries.first().click();
  await entries.getByText('Protocol.txt').waitFor();
  await page.keyboard.press('Enter');
  const protocolText = page.locator('#file-body').getByText('Count each well once.');
  await protocolText.waitFor();
  assert.equal(await fileTabs.count(),1,'Folder and preview share one history');
  await previousFile.click();
  await entries.getByText('Protocol.txt').waitFor();
  await nextFile.click();
  await protocolText.waitFor();
  const pathBar = page.locator('#file-crumbs');
  assert.deepEqual(await pathBar.locator('.path-part').allTextContents(),['/workspace','Notes','Protocol.txt']);
  assert.equal(await page.locator('#file-address').inputValue(),'/workspace/Notes/Protocol.txt');
  await pathBar.getByRole('button',{name:'Contents of /workspace/Notes/',exact:true}).click();
  await page.locator('#path-choices [aria-current=true]').getByText('Protocol.txt').waitFor();
  await page.keyboard.press('Escape');
  const deepPath = '/workspace/Notes/Sequencing runs/December batch/Replicate 3/';
  const moreFolders = pathBar.getByRole('button',{name:'Show hidden folders'});
  await page.locator('#file-edit').click();
  await fileAddress.fill(deepPath);
  await fileAddress.press('Enter');
  await moreFolders.waitFor();
  assert.equal(await pathBar.locator('[aria-current=location]').textContent(),'Replicate 3');
  assert.ok(await pathBar.evaluate(bar => bar.scrollWidth <= bar.clientWidth &&
    bar.clientHeight <= bar.querySelector('[aria-current=location]').offsetHeight),
    'The address fits on one line without horizontal scrolling');
  await page.locator('#focus-browser').click();
  await moreFolders.waitFor({state:'hidden'});
  assert.deepEqual(await pathBar.locator('.path-part:visible').allTextContents(),
    ['/workspace','Notes','Sequencing runs','December batch','Replicate 3']);
  await page.locator('#focus-browser').click();
  await moreFolders.click();
  await page.locator('#path-choices').getByRole('button',{name:'Sequencing runs',exact:true}).click();
  assert.equal(await fileAddress.inputValue(),'/workspace/Notes/Sequencing runs/');
  await previousFile.click();
  await page.locator('#file-edit').click();
  assert.equal(await fileAddress.inputValue(),deepPath);
  await fileAddress.press('Escape');
  await previousFile.click();
  await protocolText.waitFor();
  await pathBar.getByRole('button',{name:'Notes',exact:true}).click();
  await entries.getByText('Protocol.txt').waitFor();
  await page.keyboard.press('Backspace');
  await entries.getByText('plate.csv').waitFor();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  const fileCell = page.locator('#file-body').getByText('A01',{exact:true});
  await fileCell.waitFor();
  await page.locator('#file-meta').getByText('4 rows · 3 columns',{exact:false}).waitFor();
  await page.locator('#file-edit').click();
  await fileAddress.fill('/workspace/Notes/');
  await fileAddress.press('Escape');
  await fileCell.waitFor();
  await page.locator('#file-edit').click();
  await fileAddress.fill('/workspace/Notes/');
  await fileAddress.press('Enter');
  await entries.getByText('Protocol.txt').click({modifiers:['ControlOrMeta']});
  await protocolText.waitFor();
  assert.equal(await fileTabs.count(),2,'Explicitly open a second file tab');
  await page.getByRole('button',{name:'Close Protocol.txt'}).click();
  await entries.getByText('Protocol.txt').waitFor();
  await previousFile.click();
  await fileCell.waitFor();
  const leftToggle = page.locator('#show-sidebar'), rightToggle = page.locator('#show-details');
  const reply = page.getByRole('textbox',{name:'Message',exact:true});
  if (process.env.BT_CHAT_SCREENSHOT) await page.screenshot({path:process.env.BT_CHAT_SCREENSHOT});
  assert.equal(await chatList.getByText('Pinned',{exact:true}).count(),0);
  await page.locator('#title').click();
  await page.locator('#chat-menu #rename-chat').waitFor();
  await page.keyboard.press('Escape');
  await reply.fill('Keep this draft');
  await page.locator('#new-tab').click();
  await page.locator('#browser-recent').getByRole('button',{name:'plate.csv',exact:true}).click();
  await fileCell.waitFor();
  await page.locator('#focus-browser').click();
  assert.equal(await reply.isVisible(),false);
  assert.ok((await page.locator('#details').boundingBox()).width >= page.viewportSize().width-1);
  await page.keyboard.press('Escape');
  await fileCell.waitFor();
  assert.equal(await reply.inputValue(),'Keep this draft');
  await page.locator('#my-profile').click();
  await page.locator('#account-menu').getByRole('menuitem',{name:'Account',exact:true}).click();
  await page.locator('#account-name').getByText('Sina Test',{exact:true}).waitFor();
  assert.equal(await page.locator('#my-profile .profile-name').textContent(),'Sina Test');
  assert.equal(await page.locator('#account-space').textContent(),'Assay');
  await page.locator('.settings-nav').getByRole('link',{name:'Hosts'}).click();
  const settingsWorkspaces = page.locator('#settings-workspaces');
  const hostsTable = settingsWorkspaces.getByRole('table',{name:'Hosts'});
  await hostsTable.getByRole('button',{name:/Combinatorics/}).waitFor();
  await hostsTable.getByRole('columnheader',{name:'Location'}).waitFor();
  if (process.env.BT_HOSTS_SCREENSHOT) await page.screenshot({path:process.env.BT_HOSTS_SCREENSHOT});
  assert.equal(await settingsWorkspaces.getByRole('button',{name:/Sign in/}).count(),0);
  await settingsWorkspaces.getByRole('button',{name:'New isolated folder'}).click();
  await page.locator('#space-name').waitFor();
  await page.keyboard.press('Escape');
  await settingsWorkspaces.getByRole('button',{name:'Join via link'}).click();
  await page.getByLabel('Invitation or chat link').waitFor();
  await page.keyboard.press('Escape');
  const settingsSearch = page.getByRole('searchbox',{name:'Find a setting'});
  await page.keyboard.press('Meta+k');
  assert.ok(await settingsSearch.evaluate(input => document.activeElement === input));
  await settingsSearch.fill('not a setting');
  await page.getByText('No matching settings').waitFor();
  await settingsSearch.fill('model key');
  await settingsSearch.press('Enter');
  await page.locator('#settings-keys').waitFor();
  assert.equal(await settingsSearch.inputValue(),'');
  assert.equal(await page.locator('.settings-nav a:visible').count(),4);
  await page.locator('#leave-settings').click();
  await fileCell.waitFor();
  assert.equal(await reply.inputValue(),'Keep this draft');
  await leftToggle.click();
  assert.equal(await page.locator('.rail,.web-workspaces,.web-scope').count(),0);
  assert.equal(await page.locator('.sidebar-footer').isVisible(),false,'The account controls fold with the sidebar');
  await page.locator('#toolbar-new-chat').click();
  await page.locator('#draft-input').waitFor();
  const wellImage = {name:'well.png',mimeType:'image/png',
    buffer:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jkWQAAAAASUVORK5CYII=','base64')};
  await page.locator('#draft-file').setInputFiles(wellImage);
  await page.waitForFunction(() => document.querySelector('#draft-remove img')?.naturalWidth === 1);
  await page.locator('#draft-remove').click();
  assert.equal(await page.locator('#draft-remove img').count(),0);
  assert.equal(await page.locator('#file-paths option').count(),0,'The draft has its own file suggestions');
  await page.goBack();
  await fileCell.waitFor();
  assert.equal(await reply.inputValue(),'Keep this draft');
  await page.keyboard.press('Control+k');
  const chatSearch = page.locator('#chats').getByRole('searchbox',{name:'Find a chat'});
  await chatSearch.fill('missingzz');
  await page.locator('#chats').getByText('No matching chats').waitFor();
  await chatSearch.press('Escape');
  assert.equal(await reply.inputValue(),'Keep this draft');
  await page.keyboard.press('Meta+k');
  await chatSearch.fill('assay notes');
  await chatSearch.press('Enter');
  await page.waitForURL(site+workspace(host,first)+'&task='+labChat);
  assert.equal(await chatSearch.isVisible(),false);
  assert.equal(await reply.inputValue(),'Keep this draft');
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
  if (process.env.BT_NARROW_SCREENSHOT) await page.screenshot({path:process.env.BT_NARROW_SCREENSHOT});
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
  assert.equal(await page.locator('#file-address').inputValue(),'/workspace/plate.csv');
  assert.equal(await fileCell.isVisible(),true);
  assert.equal(await reply.inputValue(),'Keep this draft');
  await resize(814);
  assert.equal(await leftToggle.getAttribute('aria-expanded'),'true');
  await leftToggle.click();
  await resize(390); await resize(1280);
  assert.equal(await leftToggle.getAttribute('aria-expanded'),'false', 'Returning to desktop preserves manual collapse');
  await leftToggle.click();
  await reply.fill('');
  await page.locator('#session-usage').click();
  const info = page.locator('#usage-details');
  await info.waitFor();
  assert.match(await page.locator('#usage-tools').innerText(),/tool call.*model call/);
  assert.match(await page.locator('#session-usage').innerText(),/486 tokens\s+\(\$0\.0123\)/);
  await page.locator('#usage-tool-names').getByText('read × 2').waitFor();
  assert.equal(await info.getByRole('button',{name:'Done'}).count(),0);
  if (process.env.BT_USAGE_SCREENSHOT) await page.screenshot({path:process.env.BT_USAGE_SCREENSHOT});
  await reply.click();
  await info.waitFor({state:'hidden'});
  await reply.fill('/usage');
  await reply.press('Enter');
  await info.waitFor();
  await page.locator('#usage-subagents').click();
  await page.locator('#details #graph-panel').waitFor({state:'visible'});
  pending = [];
  await page.locator('#new-chat').click();
  await page.getByRole('textbox',{name:'First message',exact:true}).waitFor({state:'visible'});
  assert.equal(await page.locator('#details').isVisible(),false,'A new draft closes the previous chat’s graph');
  await page.goBack();
  await page.locator('#details #graph-panel').waitFor({state:'visible'});
  assert.equal(await reply.isVisible(),true,'Returning to the chat restores its composer and graph');
  await page.locator('#new-chat').click();
  assert.equal(await page.locator('#title').isVisible(),false, 'A draft does not display a previous chat title');
  assert.equal(await page.locator('.sidebar-header button').count(),0);
  await page.locator('#settings').click();
  await page.locator('#settings-filter').fill('rename folder');
  await page.locator('#settings-filter').press('Enter');
  await page.locator('#folder-settings').waitFor();
  assert.equal(await page.locator('#workspace-name').textContent(),'Assay');
  if (process.env.BT_SANDBOX_SCREENSHOT) await page.screenshot({path:process.env.BT_SANDBOX_SCREENSHOT});
  assert.deepEqual(await page.locator('#folder-actions button').allTextContents(),
    ['Rename folder','Delete folder…']);
  await page.getByRole('button',{name:'Rename folder'}).click();
  assert.equal(await page.locator('#space-name').inputValue(),'Assay');
  await page.keyboard.press('Escape');
  await page.locator('#spaces-dialog').waitFor({state:'hidden'});
  for (const name of ['Updated assay','Assay']) {
    await page.getByRole('button',{name:'Rename folder'}).click();
    await page.locator('#space-name').fill(name);
    await page.getByRole('button',{name:'Save name'}).click();
    await page.locator('#spaces-dialog').waitFor({state:'hidden'});
    assert.equal(await page.locator('#workspace-name').textContent(),name);
    await page.locator('#workspace-directory').getByRole('cell',{name,exact:true}).waitFor();
  }
  let confirmation;
  page.once('dialog', async dialog => { confirmation = dialog.message(); await dialog.dismiss(); });
  await page.getByRole('button',{name:'Delete folder…'}).click();
  assert.match(confirmation,/“Assay” for everyone.*chats, traces and shared files/);
  await page.locator('#leave-settings').click();
  await page.locator('#draft-input').waitFor();
  await page.getByRole('textbox',{name:'First message',exact:true}).fill('Unsent in Assay');
  const bounds = await page.locator('.draft-form').boundingBox();
  const welcome = await page.locator('.draft-welcome').boundingBox();
  assert.ok(Math.abs((welcome.y + bounds.y + bounds.height)/2 - 400) < 40, 'Center the draft and heading together');
  assert.ok(bounds.y >= welcome.y + welcome.height && bounds.y - welcome.y - welcome.height < 12,
    'Keep the prompt next to the composer on hosted and private drafts');
  await page.locator('#draft-audience').click();
  if (process.env.BT_PEOPLE_SCREENSHOT) await page.screenshot({path:process.env.BT_PEOPLE_SCREENSHOT});
  await page.getByRole('button',{name:'Invite to chat…'}).click();
  await page.getByRole('heading',{name:'Invite to a new chat'}).waitFor();
  assert.equal(invitations.length,0,'Reviewing the destination does not create an invitation');
  await page.getByRole('button',{name:'Create chat and link'}).waitFor();
  assert.equal(invitations.length,0,'Cancel leaves the draft untouched');
  await page.locator('#spaces-dialog').getByRole('button',{name:'Close'}).click();
  await page.getByLabel('Choose host').selectOption('join');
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
  const filter = page.getByRole('searchbox',{name:'Search folders'});
  if (process.env.BT_FOLDER_SCREENSHOT) {
    await page.locator('.folder-choice').getByText('Proofs',{exact:true}).waitFor();
    await page.screenshot({path:process.env.BT_FOLDER_SCREENSHOT});
  }
  await filter.fill('roo');
  await page.locator('.folder-choice').getByText('Proofs',{exact:true}).waitFor();
  assert.equal(await page.locator('.folder-choice').getByText('Raw data',{exact:true}).isVisible(),false);
  await page.locator('.folder-choice').getByText('Proofs',{exact:true}).click();
  assert.equal(await filter.inputValue(),'');
  assert.equal(await page.evaluate(() => document.activeElement.id),'project-filter');
  await page.getByRole('button',{name:'Use this folder'}).click();
  await page.locator('#draft-model').click();
  await page.locator('#model-list').getByRole('button',{name:/lab\/alternate/}).click();
  await page.locator('#automatic-route').click();
  await page.locator('#draft-model').getByText('alternate',{exact:true}).waitFor();
  await page.locator('#draft-audience').click();
  await page.locator('#audience-people').getByLabel('Lior').waitFor();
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
  await page.locator('#draft-file').setInputFiles(wellImage);
  await page.locator('#draft-remove img').waitFor();
  await page.locator('#draft-send').click();
  await page.locator('#draft-status').getByText(/Send again/).waitFor();
  await page.reload();
  await page.locator('#draft-restore-image').getByText(/Delivery unconfirmed/).waitFor();
  assert.ok(await page.locator('#draft-send').isDisabled());
  assert.ok(await page.evaluate(() => !JSON.stringify(sessionStorage).includes('iVBORw0KG')));
  await page.locator('#draft-file').setInputFiles(wellImage);
  await page.locator('#draft-remove img').waitFor();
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
  assert.equal(await page.locator('#chat-folder span').textContent(),'Proofs');
  await page.waitForFunction(() => document.getElementById('participants').getAttribute('aria-label') === 'Members (2)');
  assert.equal(roots[0].data.model_id,'lab/alternate');
  assert.equal(roots[0].root.provider_endpoint,null);
  assert.equal(posts.length,2);
  assert.equal(posts[0].action,'chat');
  assert.equal(posts[0].data.message_id,posts[1].data.message_id);
  assert.equal(posts[0].data.images[0].data,wellImage.buffer.toString('base64'));
  assert.deepEqual(posts[0].data,posts[1].data);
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

  gatewayRegistered = true; // Added on another machine after this hosted page was loaded.
  await page.locator('#new-chat').click();
  await page.locator('#draft-input').fill('Compare measurements');
  await page.locator('#draft-model').click();
  await page.locator('#model-connection').selectOption('Janelia');
  await page.locator('#model-list').getByRole('button',{name:'lab/managed'}).click();
  await page.locator('#draft-send').click();
  await page.waitForURL('**/*task=*');
  assert.equal(roots.at(-1).data.connection_id,'Janelia','The first request must select the gateway');
  assert.equal(roots.at(-1).data.model_id,'lab/managed');
  assert.equal(roots.at(-1).root.provider_endpoint,null,'A gateway never inherits the previous OpenRouter route');

  // Hold acknowledgments while the author moves between roots in the same workspace.
  const submittedId = roots.at(-1).root.session_id;
  const openRoot = async id => {
    await chatList.locator('[data-id="'+id+'"] .chat-item').click();
    await page.waitForURL(site+workspace(host,second)+'&task='+id);
    await page.locator('#attach-image').waitFor();
  };
  const sendReply = async (id = submittedId, space = second) => {
    let receive;
    const observed = new Promise(resolve => { receive = resolve; });
    const target = site+'/w/'+space+'/sessions/'+id+'/{message,chat}';
    await page.route(target, receive, {times:1});
    await Promise.all([page.waitForRequest(target),page.locator('#send-message').click()]);
    return observed;
  };
  await reply.fill('Check the row count');
  const firstTry = await sendReply();
  await firstTry.fulfill({status:503,json:{message:'Response lost'}});
  await page.locator('#compose-status').getByText('Response lost',{exact:false}).waitFor();
  await openRoot(otherChat);
  await reply.fill('My other project');
  await openRoot(submittedId);
  assert.equal(await reply.inputValue(),'Check the row count');
  const retry = await sendReply();
  assert.deepEqual(retry.request().postDataJSON(),firstTry.request().postDataJSON(),
    'Retry after a switch must keep the original request identity');
  await reply.fill('Compare the means next');
  await openRoot(otherChat);
  assert.equal(await reply.inputValue(),'My other project');
  assert.ok(await page.locator('#send-message').isEnabled(),'A delayed send only locks its own chat');
  await retry.fulfill({json:{outcome:'dispatched'}});
  await openRoot(submittedId);
  await page.locator('#send-message:enabled').waitFor();
  assert.equal(await reply.inputValue(),'Compare the means next','Late success preserves the next edit');
  const delayed = await sendReply();
  await openRoot(otherChat);
  await delayed.fulfill({status:503,json:{message:'Cannot reach the first chat'}});
  await openRoot(submittedId);
  await page.locator('#compose-status').getByText('Cannot reach the first chat',{exact:false}).waitFor();
  assert.equal(await reply.inputValue(),'Compare the means next');
  const dropped = await sendReply();
  assert.deepEqual(dropped.request().postDataJSON(),delayed.request().postDataJSON());
  await dropped.fulfill({status:410,json:{code:'message_dropped',message:'Message was dropped. Send it again.'}});
  await page.locator('#compose-status').getByText('Message was dropped.',{exact:false}).waitFor();
  assert.equal(await reply.inputValue(),'Compare the means next');
  await open(host,first,labChat);
  await page.locator('#attach-image').waitFor();
  assert.notEqual(await reply.inputValue(),'Compare the means next');
  await open(host,second,submittedId);
  await page.locator('#attach-image').waitFor();
  assert.equal(await reply.inputValue(),'Compare the means next');
  const acknowledged = await sendReply();
  assert.notEqual(acknowledged.request().postDataJSON().message.message_id,dropped.request().postDataJSON().message.message_id);
  await acknowledged.fulfill({json:{outcome:'dispatched'}});
  await page.waitForFunction(() => document.getElementById('message-input').value === '');

  // A rejected first POST leaves an editable draft, including its attachment.
  const rejectedText = 'Review the chart';
  await reply.fill(rejectedText);
  await page.locator('#image-file').setInputFiles(wellImage);
  await page.locator('#remove-image img').waitFor();
  const oversized = await sendReply();
  await oversized.fulfill({status:413,json:{message:'The reply exceeds the host limit.'}});
  await page.locator('#compose-status').getByText('The reply exceeds the host limit.',{exact:false}).waitFor();
  assert.equal(await reply.inputValue(),rejectedText);
  assert.ok(await page.locator('#remove-image img').isVisible());
  await page.getByRole('button',{name:'Send message',exact:true}).waitFor();
  await page.reload();
  await page.locator('#attach-image').waitFor();
  assert.equal(await reply.inputValue(),rejectedText);
  await page.getByText('Reattach '+wellImage.name).waitFor();
  await page.locator('#remove-image').click();
  await reply.fill('Review the summary instead');
  const corrected = await sendReply();
  const rejectedBody = oversized.request().postDataJSON(), correctedBody = corrected.request().postDataJSON();
  assert.notEqual(correctedBody.message.message_id,rejectedBody.message.message_id);
  assert.deepEqual(correctedBody.message.parts,[{Text:{text:'Review the summary instead'}}]);
  await corrected.fulfill({json:{outcome:'dispatched'}});
  await page.waitForFunction(() => document.getElementById('message-input').value === '');

  // A delayed directory refresh must not turn an addressed note into an agent request.
  const sharedId = roots[0].root.session_id;
  await openRoot(sharedId);
  await page.waitForFunction(() => document.getElementById('participants').getAttribute('aria-label') === 'Members (2)');
  await reply.fill('@Lior can you check this?');
  const note = await sendReply(sharedId);
  assert.ok(note.request().url().endsWith('/chat'));
  await note.fulfill({status:503,json:{message:'Please retry the note'}});
  await page.locator('#compose-status').getByText('Please retry the note',{exact:false}).waitFor();
  await openRoot(otherChat);
  const audiencePath = site+'/w/'+second+'/sessions/'+sharedId+'/audience';
  let releaseAudience;
  const heldAudience = new Promise(resolve => { releaseAudience = resolve; });
  await page.route(audiencePath,route => heldAudience.then(() => route.fallback()),{times:1});
  await Promise.all([page.waitForRequest(audiencePath),openRoot(sharedId)]);
  const noteRetry = await sendReply(sharedId);
  releaseAudience();
  assert.equal(noteRetry.request().url(),note.request().url());
  assert.deepEqual(noteRetry.request().postDataJSON(),note.request().postDataJSON());
  await noteRetry.fulfill({json:{outcome:'appended'}});
  await page.waitForFunction(() => document.getElementById('message-input').value === '');

  // An unsent reply restored in a new document has no established route.
  const restoredNote = '@Lior please check the restored measurements';
  await reply.fill(restoredNote);
  await open(host,first,labChat);
  let audienceRequest;
  const delayedAudience = new Promise(resolve => { audienceRequest = resolve; });
  await page.route(audiencePath,audienceRequest,{times:1});
  // Only one of two namesakes belongs to this chat. Its picker offered @Lior.
  duplicateName = true;
  await open(host,second,sharedId);
  await page.locator('#attach-image').waitFor();
  assert.equal(await reply.inputValue(),restoredNote);
  const beforeRestoredSend = posts.length;
  await reply.press('Enter');
  await page.locator('#compose-status').getByText('Wait for the chat members to load, then send again.',{exact:false}).waitFor();
  assert.equal(posts.length,beforeRestoredSend);
  await (await delayedAudience).fulfill({status:503,json:{message:'Could not load the chat members'}});
  await page.locator('#compose-status').getByText('Could not load the chat members',{exact:false}).waitFor();
  let retryAudienceRequest;
  const retryAudience = new Promise(resolve => { retryAudienceRequest = resolve; });
  await page.route(audiencePath,retryAudienceRequest,{times:1});
  await reply.press('Enter');
  await page.locator('#compose-status').getByText('Wait for the chat members to load, then send again.',{exact:false}).waitFor();
  assert.equal(await reply.inputValue(),restoredNote);
  assert.equal(posts.length,beforeRestoredSend);
  duplicateName = false;
  await (await retryAudience).fallback();
  await page.waitForFunction(() => document.getElementById('participants').getAttribute('aria-label') === 'Members (2)');
  const restoredSend = page.waitForRequest(req => req.method() === 'POST' && req.url().endsWith('/'+sharedId+'/chat'));
  await reply.press('Enter');
  assert.equal((await restoredSend).postDataJSON().text,'@'+lior+' please check the restored measurements');
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  assert.equal(posts.length,beforeRestoredSend+1);
  await openRoot(submittedId);

  const group = page.getByRole('button',{name:'Group chats by host'});
  assert.equal(await group.getAttribute('aria-pressed'),'false');
  assert.equal(await page.locator('#chats .dot').count(),0);
  assert.equal(await chatList.locator('.origin').count(),0);
  assert.equal(await chatList.locator('.line[data-label^="Lab notes —"]').count(),2);
  await group.click();
  assert.equal(await page.locator('#chats .origin').count(),0,'Grouped chats already have a workspace heading');
  const assay = page.locator('#chats .host-section').filter({has:page.getByRole('button',{name:/^Lab notes · Assay/})});
  await assay.locator('.host-title').waitFor();
  assert.equal(await assay.getByRole('button',{name:/^Direct message with Lior/}).count(),1);
  assert.equal(await page.locator('#chats details').count(),0);
  await assay.getByRole('button',{name:/^Lab notes · Assay/}).click();
  await page.waitForURL(site+workspace(host,first)+'&task='+labChat);
  await page.locator('#chats').getByRole('button',{name:'Direct message with Lior · Host aaaaaaaa',exact:true}).click();
  await page.locator('#direct-input').waitFor({state:'visible'});
  assert.equal(await page.locator('#details').isVisible(),false);
  await page.locator('#new-chat').click();
  await choose(host,second);
  await group.click();
  await page.locator('#chats').getByRole('button',{name:/Direct message with Lior.*aaaaaaaa/}).click();
  await page.waitForURL(site+workspace(host,second)+'#dm/'+lior);
  await page.locator('#direct-title').getByText('Lior').waitFor();
  assert.equal(await page.locator('#title').isVisible(),false, 'Only the DM title is visible in direct messages');
  assert.equal(await page.locator('#details').isVisible(),false);

  // A second, authenticated host has the same workspace and chat IDs after a clone.
  await open(clone,first,labChat);
  await checkFiles('clone.csv');
  assert.equal(await chatList.getByRole('button',{name:/^Direct message with Lior/}).count(),2,
    'The same person on different hosts has two separate conversations');
  await page.locator('#new-chat').click();
  const picker = page.getByLabel('Choose host');
  assert.ok(await picker.locator('option').evaluateAll((opts, destinations) => destinations.every(value => opts.some(o=>o.value===value)), [workspace(host,first),workspace(clone,first)]));
  await choose(host,first);
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'Unsent in Assay');
  await choose(clone,first);
  assert.equal(await page.getByRole('textbox',{name:'First message',exact:true}).inputValue(),'');
  const otherHostChat = chatList.getByRole('button',{name:/^Lab notes · Assay.*aaaaaaaa/});
  const globeColors = () => chatList.locator('.line[data-label^="Lab notes — Assay"]>.globe')
    .evaluateAll(icons => Object.fromEntries(icons.map(icon => [icon.parentElement.dataset.label,icon.style.color])));
  const colors = await globeColors();
  assert.equal(new Set(Object.values(colors)).size,2,'Two machines with cloned chats have different globe colors');
  await otherHostChat.hover();
  await preview.waitFor();
  assert.match(await preview.innerText(),/aaaaaaaa/);
  assert.equal(await preview.locator('.globe').evaluate(icon=>icon.style.color),
    Object.entries(colors).find(([label])=>label.includes('aaaaaaaa'))[1]);
  if (process.env.BT_HOST_SCREENSHOT) await page.screenshot({path:process.env.BT_HOST_SCREENSHOT});
  await otherHostChat.click();
  await page.waitForURL(site+workspace(host,first)+'&task='+labChat);
  await checkFiles('plate.csv');
  assert.deepEqual(await globeColors(),colors,'The globe follows the host across selection changes');
  await chatList.getByRole('button',{name:/^Lab notes · Assay.*bbbbbbbb/}).click();
  await page.waitForURL(site+workspace(clone,first)+'&task='+labChat);
  await checkFiles('clone.csv');
  await page.locator('#new-chat').click();
  await page.locator('#draft-project').click();
  const folderDialog = page.locator('#draft-project-dialog');
  await folderDialog.getByText('The workspace folder is unavailable.').waitFor();
  assert.equal(await folderDialog.getByRole('button',{name:'Use this folder'}).isDisabled(),true);
  await folderDialog.getByRole('button',{name:'Close folder picker'}).click();
  assert.equal(await page.locator('#draft-project strong').textContent(),'New chat folder');

  subject = lior;
  await open(clone,first,labChat);
  await page.locator('#new-chat').click();
  assert.equal(await picker.locator('option').evaluateAll((opts,path) => opts.some(o=>o.value.startsWith(path)), host),false);
  assert.equal(await page.locator('#chats').getByText('Count the coefficients').count(),0);
  await page.setViewportSize({width:390,height:740});
  await page.getByRole('textbox',{name:'First message',exact:true}).waitFor({state:'visible'});
  const fits = await page.locator('.draft-card').evaluate(card => card.scrollWidth <= card.clientWidth+2 && card.getBoundingClientRect().right <= innerWidth);
  assert.ok(fits,'The three selectors and model fit a narrow composer');
  await page.getByLabel('Choose host').selectOption('join');
  await page.getByLabel('Invitation or chat link').fill(site+workspace(host,second)+'&task='+otherChat);
  await page.getByRole('button',{name:'Open link'}).click();
  await page.waitForURL(site+workspace(host,second)+'&task='+otherChat);
  await page.locator('#title').getByText('Lab notes').waitFor();

  // Explicit chat selection creates browser history. Back and Forward keep each draft
  // and only restore the view, even when the intervening page is Settings.
  await resize(1280);
  await open(host,second,otherChat);
  await page.locator('#attach-image').waitFor();
  await reply.fill('Draft for Lab notes');
  const beforeHistory = posts.length;
  await openRoot(submittedId);
  await reply.fill('Draft for Compare measurements');
  await page.locator('#settings').click();
  await page.locator('#settings-general').waitFor();
  await page.goBack();
  await reply.waitFor();
  assert.equal(await reply.inputValue(),'Draft for Compare measurements');
  await page.goBack();
  await page.waitForURL(site+workspace(host,second)+'&task='+otherChat);
  await page.waitForFunction(() => document.getElementById('message-input').value === 'Draft for Lab notes');
  await page.goForward();
  await page.waitForURL(site+workspace(host,second)+'&task='+submittedId);
  await page.waitForFunction(() => document.getElementById('message-input').value === 'Draft for Compare measurements');
  await page.goForward();
  await page.locator('#settings-general').waitFor();
  await page.locator('#leave-settings').click();
  await reply.waitFor();
  assert.equal(posts.length,beforeHistory,'History never submits drafts');

  // A fresh draft initially loads a directory without waking the workspace.
  await page.goto(site+workspace(host,second)+'#new-chat');
  await page.locator('#draft-input').waitFor();
  await openRoot(submittedId);
  assert.equal(await reply.inputValue(),'Draft for Compare measurements');
  await page.goBack();
  await page.locator('#draft-input').waitFor();
  await page.goForward();
  await page.locator('#attach-image').waitFor();

  // A read that is slow, fails late or finishes after being cancelled belongs to
  // its original selection. Test keyboard submission as well as the disabled button.
  await page.evaluate(() => {
    const read = File.prototype.arrayBuffer;
    window.attachmentReads = new Map();
    File.prototype.arrayBuffer = async function() {
      await new Promise((resolve,reject) => window.attachmentReads.set(this.name,{resolve,reject}));
      return read.call(this);
    };
    window.restoreImageRead = () => { File.prototype.arrayBuffer = read; };
  });
  const chooseImage = name => page.locator('#image-file').setInputFiles({...wellImage,name});
  const completeImage = (name, fail = false) => page.evaluate(([name,fail]) => {
    const {resolve,reject} = window.attachmentReads.get(name);
    if (fail) reject(new Error('Late read failure'));
    else resolve();
  },[name,fail]);
  const beforeImage = posts.length;
  const paused = 'cancelled.png', superseded = 'superseded.png', intended = 'intended.png';
  await chooseImage(paused);
  await page.getByText('Preparing '+paused).waitFor();
  assert.ok(await page.locator('#send-message').isDisabled());
  await reply.press('Enter');
  assert.equal(posts.length,beforeImage);
  await page.locator('#remove-image').click();
  await chooseImage(superseded);
  await page.getByText('Preparing '+superseded).waitFor();
  await chooseImage(intended);
  await page.getByText('Preparing '+intended).waitFor();
  await completeImage(paused);
  await completeImage(superseded,true);
  assert.ok(await page.locator('#send-message').isDisabled());
  await completeImage(intended);
  await page.locator('#remove-image img').waitFor();
  assert.equal(await page.locator('#remove-image').getAttribute('aria-label'),'Remove '+intended);
  const imagePost = await sendReply();
  const parts = imagePost.request().postDataJSON().message.parts;
  assert.equal(parts[1].Image.image.data,wellImage.buffer.toString('base64'));
  await imagePost.fulfill({json:{outcome:'dispatched'}});
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  await page.evaluate(() => window.restoreImageRead());

  // Cross-workspace routes keep unsent text and image metadata for the verified destination.
  subject = owner;
  await resize(1280);
  const draftReply = 'Unsent observations from this exact chat';
  const replyPath = (route,space,id) => site+workspace(route,space)+'&task='+id;
  const replyDrafts = () => page.evaluate(() => Object.entries(sessionStorage)
    .filter(([key]) => key.startsWith('belltower.reply-draft.v1.')));
  async function waitForReply(route,space,id) {
    await page.waitForURL(replyPath(route,space,id));
    await page.locator('#attach-image').waitFor();
  }
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  await reply.fill(draftReply);
  const draftImage = {...wellImage,name:'draft-only.png'};
  await page.locator('#image-file').setInputFiles(draftImage);
  await page.locator('#remove-image img').waitFor();
  await checkFiles('plate.csv');
  await page.locator('.file-link').getByText('Notes',{exact:true}).click();
  await page.locator('.file-link').getByText('Protocol.txt',{exact:true}).click();
  await protocolText.waitFor();
  await page.locator('#new-tab').click();
  await checkFiles('plate.csv');
  await page.locator('.file-link').getByText('plate.csv',{exact:true}).click();
  await fileCell.waitFor();
  const stored = await replyDrafts();
  assert.equal(stored.filter(([,text]) => text === draftReply).length,1);
  assert.ok(stored.every(([,text]) => !text.includes('iVBORw0KG')));
  await chatList.getByRole('button',{name:'Lab notes · Combinatorics',exact:true}).click();
  await waitForReply(host,second,otherChat);
  assert.notEqual(await reply.inputValue(),draftReply);
  assert.equal(await page.locator('#file-tabs').getByRole('button',{name:'Protocol.txt',exact:true}).count(),0);
  await chatList.getByRole('button',{name:/^Lab notes · Assay.*aaaaaaaa/}).click();
  await waitForReply(host,first,labChat);
  assert.equal(await reply.inputValue(),draftReply);
  await fileCell.waitFor();
  await page.locator('#file-tabs').getByRole('button',{name:'Protocol.txt',exact:true}).click();
  await protocolText.waitFor();
  await page.locator('#file-tabs').getByRole('button',{name:'plate.csv',exact:true}).last().click();
  await fileCell.waitFor();
  await previousFile.click();
  await page.locator('.file-link').getByText('plate.csv',{exact:true}).waitFor();
  await nextFile.click();
  await fileCell.waitFor();
  assert.equal(await page.locator('#remove-image img').count(),0);
  await page.getByText('Reattach draft-only.png').waitFor();
  assert.ok(await page.locator('#send-message').isDisabled());
  await page.locator('#image-file').setInputFiles(draftImage);
  await page.locator('#remove-image img').waitFor();
  assert.ok(await page.locator('#send-message').isEnabled());
  await page.locator('#remove-image').click();
  await previousFile.click();

  // A cloned host and a different account can use the same chat identifier.
  await open(clone,first,labChat);
  await waitForReply(clone,first,labChat);
  assert.notEqual(await reply.inputValue(),draftReply);

  // Exercise a failed wire, then a tab returning before its next stream request.
  const postsBeforeExpiry = posts.length;
  peer = {json:{connection:'original'}};
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  const restore = () => page.evaluate(() => dispatchEvent(new PageTransitionEvent('pageshow',{persisted:true})));
  await reply.focus();
  peer = {status:503,json:{code:'host_offline', connection:'original'}};
  const offline = page.waitForResponse(response => response.url().includes('/connect/hosts/') && response.status() === 503);
  await restore();
  await offline;
  await reply.waitFor();
  assert.equal(await reply.evaluate(field => field === document.activeElement),true);
  assert.equal(await reply.inputValue(),draftReply);
  peer = {status:401};
  await page.getByRole('button',{name:'Sign in with ORCID'}).waitFor();
  assert.equal(page.url(),replyPath(host,first,labChat));
  assert.equal(await reply.isVisible(),false);
  peer = {json:{connection:'renewed'}};
  await page.getByRole('button',{name:'Sign in with ORCID'}).click();
  await waitForReply(host,first,labChat);
  assert.equal(await reply.inputValue(),draftReply);
  // Failing to sign out leaves the account and unsent message intact.
  await page.route(site+'/connect/logout',route => route.fulfill({status:503}),{times:1});
  await page.locator('#my-profile').click();
  await page.locator('#account-menu').getByRole('menuitem',{name:'Account',exact:true}).click();
  await page.locator('#signout button').click();
  await page.getByRole('button',{name:/Sign out failed/}).waitFor();
  await page.locator('#leave-settings').click();
  await reply.waitFor();
  assert.equal(await reply.inputValue(),draftReply);
  subject = lior;
  peer = {json:{connection:'other'}};
  const reopened = page.waitForEvent('load');
  await restore();
  await reopened;
  await waitForReply(host,first,labChat);
  assert.notEqual(await reply.inputValue(),draftReply);

  // Two visible windows can change focus without visibilitychange. A delayed
  // check for the old account must not reveal its draft after the next focus.
  await reply.fill('Private to the second account');
  const peerURL = site+'/connect/hosts/'+host.split('/')[2];
  const focus = () => page.evaluate(() => dispatchEvent(new Event('focus')));
  async function holdProbe() {
    let receive;
    const held = new Promise(resolve => { receive = resolve; });
    await page.route(peerURL, receive, {times:1});
    await Promise.all([page.waitForRequest(peerURL),focus()]);
    return held;
  }
  await page.evaluate(() => { document.cookie = '__Host-opensci-view=other; Path=/; Secure'; });
  await reply.focus();
  const unchanged = await holdProbe();
  assert.equal(await reply.isVisible(),true);
  assert.equal(await reply.inputValue(),'Private to the second account');
  assert.equal(await reply.evaluate(field => document.activeElement === field),true);
  assert.equal(await page.locator('.checking-account').count(),0);
  await unchanged.fulfill(peer);
  await page.evaluate(() => { document.cookie = '__Host-opensci-view=replaced; Path=/; Secure'; });
  let checks = 0;
  const count = req => { if (req.url() === peerURL) checks++; };
  page.on('request',count);
  let holdPair;
  const heldPair = new Promise(resolve => { holdPair = resolve; });
  await page.route(peerURL,holdPair,{times:1});
  await page.evaluate(() => {
    document.dispatchEvent(new Event('visibilitychange'));
    window.dispatchEvent(new Event('focus'));
  });
  const paired = await heldPair;
  await page.getByText('Checking your OpenSci sign-in…').waitFor();
  assert.equal(await reply.isVisible(),false);
  await paired.fulfill(peer);
  await reply.waitFor();
  page.off('request',count);
  assert.equal(checks,1,'One return to the window needs one account check');
  const stale = await holdProbe();
  subject = owner;
  const fresh = await holdProbe();
  const staleResponse = page.waitForResponse(peerURL);
  await stale.fulfill(peer);
  await staleResponse;
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  assert.equal(await reply.isVisible(),false);
  // Both the directory and host are unavailable. The relay still knows the sign-in.
  peer = {status:503,json:{code:'host_offline',connection:'replaced'}};
  await fresh.fulfill(peer);
  await page.locator('#loading').getByText('This host is offline.',{exact:false}).waitFor();
  assert.equal(await reply.isVisible(),false);
  assert.equal(posts.length,postsBeforeExpiry);
  peer = null;
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  assert.equal(await reply.inputValue(),draftReply);

  // An interrupted POST can fail before admission. Reload never posts by
  // itself, and an explicit retry keeps the original route, ID and image.
  await page.locator('#image-file').setInputFiles(draftImage);
  await page.locator('#remove-image img').waitFor();
  const lostReply = await sendReply(labChat,first);
  const original = lostReply.request().postDataJSON();
  const storedSubmission = await replyDrafts();
  assert.equal(storedSubmission.some(([,value]) => value === draftReply),false);
  assert.ok(storedSubmission.some(([key,value]) => key.endsWith('.submission') && value.includes(original.message.message_id)));
  assert.ok(storedSubmission.every(([,value]) => !value.includes(wellImage.buffer.toString('base64'))));
  await lostReply.abort();
  await page.locator('#compose-status').getByText('Delivery unconfirmed.',{exact:false}).waitFor();
  const postedBeforeReload = posts.length;
  await page.reload();
  await waitForReply(host,first,labChat);
  assert.equal(await reply.inputValue(),draftReply);
  await page.getByText('Reattach draft-only.png').waitFor();
  assert.ok(await page.getByRole('button',{name:'Retry message',exact:true}).isDisabled());
  labBranch = randomUUID();
  await page.reload();
  await waitForReply(host,first,labChat);
  await page.locator('#compose-status').getByText('Delivery unconfirmed on another branch.',{exact:false}).waitFor();
  assert.ok(await page.getByRole('button',{name:'Retry message',exact:true}).isDisabled());
  labBranch = branch;
  await page.reload();
  await waitForReply(host,first,labChat);
  const wrongImage = {...draftImage,buffer:Buffer.concat([draftImage.buffer,Buffer.from([0])])};
  await page.locator('#image-file').setInputFiles(wrongImage);
  await page.locator('#compose-status').getByText('Choose the original image',{exact:false}).waitFor();
  assert.ok(await page.getByRole('button',{name:'Retry message',exact:true}).isDisabled());
  await page.locator('#image-file').setInputFiles(draftImage);
  await page.locator('#remove-image img').waitFor();
  await reply.press('Enter');
  assert.equal(posts.length,postedBeforeReload);
  const recovered = await sendReply(labChat,first);
  assert.equal(recovered.request().url(),lostReply.request().url());
  assert.deepEqual(recovered.request().postDataJSON(),original);

  // Denial of a retry does not settle earlier delivery. A committed journal
  // record resolves it on reload and leaves a newer edit alone.
  const nextDraft = 'Next analysis after the image';
  await reply.fill(nextDraft);
  await recovered.fulfill({status:403,json:{message:'Access changed before retry.'}});
  await page.locator('#compose-status').getByText('Restore the original text',{exact:false}).waitFor();
  subject = lior;
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  assert.notEqual(await reply.inputValue(),nextDraft);
  assert.equal(await page.getByRole('button',{name:'Retry message',exact:true}).count(),0);
  subject = owner;
  pending = history({MessageAppended:{message:original.message}});
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  await page.getByText(draftReply,{exact:true}).waitFor();
  assert.equal(await reply.inputValue(),nextDraft);
  assert.equal(await page.getByRole('button',{name:'Retry message',exact:true}).count(),0);
  assert.equal((await replyDrafts()).some(([key]) => key.endsWith('.submission')),false);
  pending = [];
  await reply.fill('Clear stored text on sign out');
  const abandoned = await sendReply(labChat,first);
  await abandoned.abort();
  await page.locator('#compose-status').getByText('Delivery unconfirmed.',{exact:false}).waitFor();
  assert.ok((await replyDrafts()).some(([key]) => key.endsWith('.submission')));
  await page.route(site+'/auth/logout',route => route.fulfill({contentType:'text/html',body:'<p>Signed out</p>'}),{times:1});
  await page.locator('#my-profile').click();
  await page.locator('#account-menu').getByRole('menuitem',{name:'Account',exact:true}).click();
  await page.locator('#signout button').click();
  await page.waitForURL(site+'/auth/logout');
  assert.deepEqual(await replyDrafts(),[]);

  // Text-only workspaces reject an explicit agent mention before dispatch.
  textOnly = true;
  const rejectedAgent = '@agent please inspect this';
  const rejectedPosts = [];
  const watchRejection = request => {
    if (request.method() === 'POST' && request.url().includes('/sessions/'+labChat+'/')) rejectedPosts.push(request.url());
  };
  page.on('request',watchRejection);
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  await reply.fill(rejectedAgent);
  await reply.press('Enter');
  await page.locator('#compose-status').getByText('Your invitation allows messages to people only.',{exact:false}).waitFor();
  assert.deepEqual(rejectedPosts,[]);
  page.off('request',watchRejection);
  await open(host,second,otherChat);
  await waitForReply(host,second,otherChat);
  assert.notEqual(await reply.inputValue(),rejectedAgent);
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  assert.equal(await reply.inputValue(),rejectedAgent);
  // Text-only membership on the default host must not hide another container
  // the same participant can already access. Never offer its private files.
  await page.locator('#new-chat').click();
  await page.locator('#draft-project').click();
  await page.locator('#draft-environment').getByRole('button',{name:'Combinatorics',exact:true}).waitFor();
  assert.equal(await page.locator('#project-location').isVisible(),false);
  assert.equal(await page.locator('#draft-project-dialog ul').isVisible(),false);
  await page.keyboard.press('Escape');
  textOnly = false;
  await open(host,second,otherChat);
  await waitForReply(host,second,otherChat);

  // A Linux upgrade keeps old fileless chats alongside newly isolated chats.
  const retained = {...session(randomUUID(),'Earlier chat without files'),project_root:'/no-files'};
  sessions[host][first].push(retained);
  invitedChats.add(retained.session_id);
  const retainedFileRequests = [];
  const watchRetainedFiles = request => {
    const path = new URL(request.url()).pathname;
    if (new RegExp('/sessions/'+retained.session_id+'/(directory|file|terminal)(/|$)').test(path)) {
      retainedFileRequests.push(path);
    }
  };
  page.on('request',watchRetainedFiles);
  const browserHome = page.locator('#browser-home');
  const fileStart = browserHome.locator('[data-page=files]');
  const terminalStart = browserHome.locator('[data-page=terminal]');
  async function checkRetainedChat(isGuest) {
    await open(host,first,retained.session_id);
    await waitForReply(host,first,retained.session_id);
    if (!await page.locator('#details').isVisible()) await page.locator('#show-details').click();
    await browserHome.waitFor();
    await page.locator('#browser-empty').getByText(isGuest ? 'This chat has no shared folder.' :
      'This chat has no files.', {exact:false}).waitFor();
    assert.equal(await fileStart.isVisible(),false);
    assert.equal(await terminalStart.isVisible(),false);
    assert.equal(await page.locator('#chat-folder').isVisible(),false);
  }

  async function checkInviteScope(files) {
    await page.locator('#participants').click();
    await page.locator('#invite-members').click();
    const dialog = page.locator('#spaces-dialog');
    await dialog.waitFor();
    if (files) assert.match(await dialog.textContent(), /download files.*@agent/);
    else assert.match(await dialog.textContent(), /read and send messages in this chat/);
    await dialog.getByRole('button',{name:'Close'}).click();
  }
  mixedHistory = true;
  await checkRetainedChat(false);
  await checkInviteScope(false);
  await page.locator('#chats .chat-item').getByText('Lab notes',{exact:true}).click();
  await waitForReply(host,first,labChat);
  await checkInviteScope(true);
  await page.locator('#new-tab').click();
  await fileStart.waitFor();
  await terminalStart.waitFor();
  await checkFiles('plate.csv');
  await page.locator('#chats .chat-item').getByText(retained.display_name,{exact:true}).click();
  await waitForReply(host,first,retained.session_id);
  await page.locator('#new-chat').click();
  await page.locator('#draft-project').click();
  await page.locator('#draft-project-dialog').getByText('Raw data',{exact:true}).waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#show-details').click();
  await fileStart.click();
  await page.locator('#browser-panel').getByText('Raw data',{exact:true}).waitFor();

  chatGuest = true;
  subject = lior;
  await checkRetainedChat(true);
  await page.locator('#chats .chat-item').getByText('Lab notes',{exact:true}).click();
  await waitForReply(host,first,labChat);
  await checkFiles('plate.csv');
  assert.equal(await terminalStart.isVisible(),false);
  assert.deepEqual(retainedFileRequests,[]);
  page.off('request',watchRetainedFiles);
  // Leave the guest's remembered tray on its home page for the invitation flow below.
  await page.locator('#new-tab').click();
  sessions[host][first].pop();
  invitedChats.delete(retained.session_id);
  mixedHistory = false;
  chatGuest = false;
  subject = owner;

  // Keep the roster open while a single-chat guest outside the host directory joins.
  const watched = site+'/w/'+first+'/sessions/'+labChat+'/audience';
  const ownerRow = {subject:owner,name:'Sina'};
  await page.route(watched,r => r.fulfill({json:{readers:[ownerRow],revision:'owner'}}),{times:1});
  let acceptGuest;
  const waiting = new Promise(resolve => {acceptGuest = resolve;});
  await page.route(watched+'?after=owner',acceptGuest,{times:1});
  subject = owner;
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  await page.locator('#chat-agent').waitFor();
  await page.locator('#participants').click();
  await page.locator('#invite-members').click();
  await page.getByRole('heading',{name:'Invite to Lab notes'}).waitFor();
  await page.getByRole('button',{name:'Create invite link'}).click();
  await page.getByLabel('Single-use invitation').waitFor();
  assert.deepEqual(invitations,[{route:host,space:first,chat:labChat}]);
  await page.locator('#spaces-dialog').getByRole('button',{name:'Close'}).click();
  await page.locator('#participants[aria-label="Members (1)"]').click();
  assert.equal(await page.locator('#chat-group').isVisible(),false);
  await (await waiting).fulfill({json:{readers:[ownerRow,{subject:'guest-9',name:'Maya'}]}});
  await page.locator('#humans').getByText('Maya',{exact:true}).waitFor();
  assert.equal(await page.locator('#participants').getAttribute('aria-label'),'Members (2)');
  assert.equal(await page.locator('#chat-group').textContent(),'2');
  assert.equal(await page.locator('#chat-agent').textContent(),'1');
  await page.locator('#chats .line.current .members').waitFor();
  assert.equal(await page.locator('#agents .glyph').count(),1);
  assert.equal(await page.locator('#agents .avatar').count(),0);
  await page.locator('#participants').click();
  await page.locator('#new-chat').click();
  await page.locator('#draft-input').fill('Hello everyone');
  await page.locator('#draft-audience').click();
  await page.getByLabel('Include AI agent').uncheck();
  await page.getByRole('button',{name:'Invite to chat…'}).click();
  const sends = posts.length;
  await page.getByLabel('Chat name (optional)').fill('Study group');
  if (process.env.BT_INVITE_SCREENSHOT) await page.screenshot({path:process.env.BT_INVITE_SCREENSHOT});
  await page.getByRole('button',{name:'Create chat and link'}).click();
  await page.getByLabel('Single-use invitation').waitFor();
  const humanId = roots.at(-1).root.session_id;
  assert.equal(invitations.at(-1).chat, humanId);
  assert.equal(posts.length,sends,'Creating an invitation never sends the draft');
  await page.locator('#spaces-dialog').getByRole('button',{name:'Close'}).click();
  await waitForReply(host,first,humanId);
  assert.equal(await reply.inputValue(),'Hello everyone');
  assert.equal(roots.at(-1).root.display_name,'Study group');
  await reply.press('Enter');
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  assert.equal(posts.at(-1).action,'chat');
  assert.equal(await page.locator('#chat-agent').isVisible(),false);
  assert.equal(await page.locator('#change-model').isVisible(),false);
  assert.equal(await page.locator('#chats .line.current .robot').count(),0);
  assert.match(await page.locator('#chats .chat-item[aria-current]').getAttribute('aria-description'),/People only/);
  // The link's root is authoritative, even when a newer chat exists.
  invitedChats.add(humanId);
  roots.at(-1).root.project_root = '/workspace/Proofs';
  chatGuest = true; subject = lior;
  peer = {json:{connection:'replaced'}};
  await page.goto(site+host+'#invite='+'a'.repeat(43)+'&space='+first);
  const inBrowser = page.getByRole('button',{name:'Continue in browser'});
  await inBrowser.waitFor();
  const openApp = page.getByRole('link',{name:'Open in Belltower'});
  const appLink = new URL(await openApp.getAttribute('href'));
  assert.equal(appLink.protocol,'belltower:');
  assert.equal(appLink.pathname,host);
  assert.equal(appLink.hash,'#invite='+'a'.repeat(43)+'&space='+first);
  await openApp.focus();
  await page.keyboard.press('Shift+Tab');
  assert.ok(await inBrowser.evaluate(node => node === document.activeElement));
  await page.keyboard.press('Enter');
  await page.getByRole('heading',{name:'Lab notes'}).waitFor();
  await page.getByText('Hosted by Sina on Atlas').waitFor();
  await page.getByText('Chat, browse and download files, or ask @agent to run tools.').waitFor();
  if (process.env.BT_REVIEW_SCREENSHOT) await page.screenshot({path:process.env.BT_REVIEW_SCREENSHOT});
  await page.getByRole('button',{name:'Join as Lior'}).click();
  await waitForReply(host,first,labChat);
  assert.deepEqual((await page.locator('#chats .chat-item').allTextContents()).sort(),['Lab notes','Study group']);
  assert.equal(await page.locator('#folder-actions button').count(),0,'A chat invitation grants no folder management actions');
  assert.equal(await page.locator('#new-chat').isVisible(),false);
  await rightToggle.waitFor();
  await page.locator('#details').waitFor();
  assert.equal(await page.locator('#browser-home [data-page=terminal]').isVisible(),false);
  await page.locator('#browser-home [data-page=graph]').click();
  await page.locator('#graph-panel').waitFor();
  await page.locator('#new-tab').click();
  await checkFiles('plate.csv');
  assert.equal(await page.locator('#upload-file').isVisible(),false);
  await entries.getByText('Notes').click();
  await entries.getByText('Protocol.txt').click();
  await protocolText.waitFor();
  assert.equal(await page.locator('#file-address').inputValue(),'/Notes/Protocol.txt','Guests see a path rooted in this chat');
  await pathBar.getByRole('button',{name:'Contents of /',exact:true}).click();
  await page.locator('#path-choices').getByText('plate.csv',{exact:true}).click();
  await fileCell.waitFor();
  await rightToggle.click();
  await page.locator('#details').waitFor({state:'hidden'});
  await rightToggle.click();
  await fileCell.waitFor();
  assert.equal(await page.locator('#chat-folder').isVisible(),false);
  assert.equal(await page.locator('#chat-workspace-label').textContent(),'Atlas');
  await page.locator('.task-header #participants[aria-label="Members (2)"]').waitFor();
  assert.equal(await page.locator('#chat-group').textContent(),'2');
  assert.equal(await page.locator('#chat-agent').textContent(),'1');
  await page.locator('#chats .line.current .members').waitFor();
  assert.equal(await page.locator('#chats .line.current .counts').textContent(),'21');
  await page.locator('#chats .line.current .globe.shared-host').waitFor();
  assert.match(await page.locator('#chats .chat-item[aria-current]').getAttribute('aria-description'),/AI agent.*Hosted by Sina/);
  await page.locator('#participants').click();
  await page.locator('#humans').getByText('Sina',{exact:true}).waitFor();
  if (process.env.BT_GUEST_SCREENSHOT) await page.screenshot({path:process.env.BT_GUEST_SCREENSHOT});
  assert.equal(await page.locator('#humans button').getByText('Message',{exact:true}).count(),0);
  assert.equal(await page.locator('#invite-members').isVisible(),false);
  await page.locator('#participants').click();
  await reply.fill('I am in the right chat');
  await reply.press('Enter');
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  assert.equal(posts.at(-1).action,'chat');
  assert.equal(posts.at(-1).id,labChat);
  await reply.fill('@agent check the counts');
  await reply.press('Enter');
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  assert.equal(posts.at(-1).action,'message');
  assert.equal(posts.at(-1).id,labChat);
  // Guests can browse people-only chats too. Their previous previews and
  // history must not carry over even though the listing omits both paths.
  await page.locator('#chats .chat-item').getByText('Study group',{exact:true}).click();
  await waitForReply(host,first,humanId);
  await page.locator('#browser-home').waitFor();
  assert.equal(await page.locator('#browser-recent').isVisible(),false);
  assert.equal(await page.locator('#file-body').textContent(),'');
  await checkFiles('Proof.lean');
  assert.equal(await page.locator('#upload-file').isVisible(),false);
  await resize(390);
  if (await page.locator('#details').isVisible()) await rightToggle.click();
  await rightToggle.click();
  await page.locator('#project-files').getByText('Proof.lean',{exact:true}).waitFor();
  await resize(1280);
  // Broader personal-workspace membership preserves an explicit chat grant.
  chatGuest = false; personalMember = true;
  const workspaceOnly = session(randomUUID(),'Workspace conversation');
  sessions[host][first].push(workspaceOnly);
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  assert.match(await reply.getAttribute('placeholder'), /ask @agent/);
  if (!await page.locator('#details').isVisible()) await rightToggle.click();
  await checkFiles('plate.csv');
  await page.locator('#chats .chat-item').getByText(workspaceOnly.display_name,{exact:true}).click();
  await waitForReply(host,first,workspaceOnly.session_id);
  await page.locator('#browser-home').waitFor();
  assert.equal(await page.locator('#file-location').isVisible(),false);
  assert.equal(await reply.getAttribute('placeholder'),'Message this chat…');
  sessions[host][first].pop();
  personalMember = false; subject = owner; peer = null;

  // A private folder on a remote host has no DM inbox to switch the chat back on.
  spaces[0].host_folders = true;
  await open(host,first,labChat);
  await waitForReply(host,first,labChat);
  await page.locator('#new-chat').click();
  await page.locator('#draft-input').fill('Plot the mean signal');
  assert.ok(await page.locator('#workspace').isHidden());
  await page.locator('#draft-send').click();
  await page.waitForURL('**/*task=*');
  assert.equal(posts.at(-1).id,roots.at(-1).root.session_id);
  await waitForReply(host,first,roots.at(-1).root.session_id);
  delete spaces[0].host_folders;

  await open(host,second,otherChat);
  await waitForReply(host,second,otherChat);

  // Trusted keyboard navigation reaches a chat inside the Mac's private directory.
  await resize(814);
  const desktop = await page.context().newCDPSession(page);
  await desktop.send('Network.setUserAgentOverride',{userAgent:await page.evaluate(() => navigator.userAgent+' BelltowerDesktop/2')});
  await page.reload();
  await page.locator('#app').waitFor({state:'visible'});
  const navigation = await readFile(new URL('./macos/navigation.js',import.meta.url),'utf8');
  await page.evaluate(() => {
    window.navigationEvents = [];
    window.webkit = {messageHandlers:{workspaceNavigation:{postMessage:message => window.navigationEvents.push(message)}}};
  });
  await page.addScriptTag({content:navigation});
  await page.evaluate(() => window.renderConversationDirectory([
    {key:'a',route:'/workspace',name:'Assay',ownerName:'You',device:true,sharing:true,catalog:[{kind:'chat',id:'remote',title:'Unvisited project',updated:5}]},
    {key:'b',route:'/workspace',name:'Combinatorics',ownerName:'You',device:true,sharing:false},
  ],'b',[],true));
  assert.equal(await chatList.evaluate(el => el.shadowRoot),null);
  await page.keyboard.press('Control+k');
  await page.keyboard.type('Unvisited project');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => window.navigationEvents.some(m => m.action === 'conversation' && m.value === 'a' && m.id === 'remote'));
  const footer = page.locator('.sidebar-footer');
  for (const width of [814,390,1100]) {
    await resize(width);
    if (await leftToggle.getAttribute('aria-expanded') === 'false') await leftToggle.click();
    const buttons = await footer.getByRole('button').all();
    const boxes = await Promise.all(buttons.map(button => button.boundingBox()));
    assert.equal(boxes.length,3);
    assert.ok(boxes.every(b => Math.abs(b.y-boxes[0].y)<2) && boxes[0].x<boxes[1].x && boxes[1].x<boxes[2].x);
    const list = await chatList.boundingBox();
    assert.ok(boxes[0].y > list.y && boxes[0].y + boxes[0].height <= page.viewportSize().height);
  }
  await resize(1280);
  await page.locator('#settings').click();
  await page.locator('.settings-nav').getByRole('link',{name:'Hosts'}).click();
  const settingsTree = await desktop.send('Accessibility.getFullAXTree');
  const signIns = settingsTree.nodes.filter(n => !n.ignored && n.role.value === 'button' && /sign in/i.test(n.name.value));
  assert.equal(signIns.length,1,'The signed-out Mac Workspaces screen has one sign-in button');
  assert.equal(signIns[0].name.value,'Sign in with ORCID');
  if (process.env.BT_SETTINGS_SCREENSHOT) await page.screenshot({path:process.env.BT_SETTINGS_SCREENSHOT});
  const {model} = await desktop.send('DOM.getBoxModel',{backendNodeId:signIns[0].backendDOMNodeId});
  await page.mouse.click((model.content[0]+model.content[4])/2,(model.content[1]+model.content[5])/2);
  await page.waitForFunction(() => window.navigationEvents.filter(m => m.action === 'signin').length === 1);
  await page.evaluate(() => sessionStorage.setItem('belltower.workspace.participant','Scientist'));
  await page.route(site+'/api/workspace',route => route.fulfill({json:{live:true,project_root:'/workspace'}}));
  await page.route(site+'/chats?*',route => route.fulfill({json:{sessions:[]}}));
  await page.route(site+'/connections',route => route.fulfill({json:{connections:[{id:'local',default_model:'lab/model'}]}}));
  await page.route(site+'/sessions',route => route.fulfill({status:400,json:{message:'The selected directory is unavailable.'}}));
  await page.goto(site+host);
  await page.locator('#loading').getByText(/Sign in with ORCID through OpenSci/).waitFor();
  assert.equal(await page.locator('#new-chat').isVisible(),false,
    'A browser cannot turn a stored participant name into a signed-in session');
  assert.deepEqual(errors,[]);
  // Model the private Mac controller with two disposable origins. A reload
  // can restore a verified account's branch draft without carrying it to
  // another branch, identity, or controller port.
  const privateBase = 'http://127.0.0.1:32518', nextBase = 'http://127.0.0.1:32519';
  let privateSubject = owner, privateBranch = branch, privatePosts = [];
  await page.route(/^http:\/\/127\.0\.0\.1:3251[89]\//,async route => {
    const req = route.request(), {pathname:path} = new URL(req.url());
    const json = data => route.fulfill({json:data});
    const chat = {...session(labChat,'Local lab'),connection_id:'local'};
    if (path === '/workspace') return route.fulfill({contentType:'text/html',body:index});
    if (path === '/workspace.css' || path.startsWith('/workspace/')) return workspaceAsset(route,path);
    if (path === '/api/workspace') return json({live:true,desktop:true,subject:privateSubject,
      project_root:'/no-files',model_only:true,default_connection:'local'});
    if (path === '/api/admin/credentials') return json({credentials:[]});
    if (path === '/connections') return json({connections:[{id:'local',default_model:'lab/model'}]});
    if (path === '/models/connections/local') return json({connections:[{probe_ready:true}]});
    if (path === '/chats') return json({sessions:[chat],empty:[]});
    if (path.endsWith('/location')) return json({active_branch_id:privateBranch,root_session_id:labChat});
    if (path.endsWith('/workflow'))
      return json({inspection:{nodes:[{session:chat,active_branch_id:privateBranch,runtime_state:'Idle'}]}});
    if (path.endsWith('/task-usage')) return json({root_session_id:labChat,total:{calls:0,tokens:0,tool_calls:0,models:[]},sessions:[]});
    if (path.endsWith('/chat/window')) return json({events:[],context:[],older:null,cursor:0});
    if (path.endsWith('/events/stream')) return route.fulfill({contentType:'text/event-stream',body:': heartbeat\n\n'});
    if (path.endsWith('/message')) {
      privatePosts.push(req.postDataJSON());
      if (privatePosts.length === 1) return route.abort();
      return json({outcome:'dispatched'});
    }
    return json({});
  });
  const openPrivate = async (base = privateBase) => {
    await page.goto(base+'/workspace?task='+labChat);
    await page.locator('#message-input:not([readonly])').waitFor({state:'visible'});
    await page.locator('#attach-image').waitFor();
  };
  const privateReply = 'Keep this private follow-up';
  await openPrivate();
  await reply.fill(privateReply);
  await openPrivate();
  assert.equal(await reply.inputValue(),privateReply);
  await reply.press('Enter');
  await page.locator('#compose-status').getByText('Delivery unconfirmed.',{exact:false}).waitFor();
  privateBranch = randomUUID();
  await openPrivate();
  assert.equal(await reply.inputValue(),'');
  privateBranch = branch;
  privateSubject = lior;
  await openPrivate();
  assert.equal(await reply.inputValue(),'');
  privateSubject = owner;
  await openPrivate(nextBase);
  assert.equal(await reply.inputValue(),'');
  await openPrivate();
  assert.equal(await reply.inputValue(),privateReply);
  assert.equal(privatePosts.length,1);
  await page.getByRole('button',{name:'Retry message',exact:true}).click();
  await page.waitForFunction(() => document.getElementById('message-input').value === '');
  assert.deepEqual(privatePosts,[privatePosts[0],privatePosts[0]]);
  await openPrivate();
  assert.equal(await reply.inputValue(),'');
  privateSubject = undefined;
  await page.goto(privateBase+'/workspace?task='+labChat);
  await page.locator('#loading').getByText(/Sign in with ORCID through OpenSci/).waitFor();
  assert.equal(await reply.isVisible(),false);
  assert.deepEqual(errors,[]);
  const target = {id:'test-lab',kind:'search',endpoint:'https://lab.invalid'};
  const changed = [];
  await page.route(site+'/download/style.css',async route => route.fulfill({contentType:'text/css',
    body:await readFile(new URL('../routed-host/download/style.css',import.meta.url))}));
  await page.route(site+'/connect/**',async route => {
    const req = route.request(), path = new URL(req.url()).pathname.slice('/connect/'.length);
    if (path === 'keys' || ['home.mjs','account-keys.mjs'].includes(path)) {
      const file = path === 'keys' ? 'home.html' : path;
      return route.fulfill({body:await readFile(new URL('../routed-host/'+file,import.meta.url)),
        contentType:file.endsWith('html') ? 'text/html' : 'text/javascript'});
    }
    const json = data => route.fulfill({json:data});
    if (path === 'desktop/account') return json({subject:owner,connection:'account-preview',hosts:[
      {name:'Laptop',online:false,pin:'b'.repeat(64)}, {name:'Atlas',online:true,pin:'a'.repeat(64)}]});
    if (path === 'keys/list') return json({subject:owner,keys:[{...target,kind:'model'},target]});
    if (path === 'device/devices') return json({subject:owner,devices:[]});
    if (path === 'keys/save') { changed.push(req.postDataJSON()); return json({}); }
    return route.abort();
  });
  await page.context().addCookies([{name:'__Host-opensci-view',value:'account-preview',url:site,secure:true}]);
  await page.goto(site+'/connect/keys');
  const remote = page.getByRole('table',{name:'Your hosts'});
  await remote.getByRole('link',{name:'Atlas'}).waitFor();
  assert.deepEqual(await remote.locator('tbody tr td:first-child').allTextContents(),['Atlas','Laptop']);
  assert.equal(await remote.getByRole('link',{name:'Laptop'}).count(),0);
  const webKey = page.getByRole('table',{name:'API keys'}).getByRole('row').filter({hasText:'Web search'});
  await webKey.getByRole('button',{name:'Replace key'}).click();
  await page.locator('#secret').fill('fixture-web');
  await page.locator('#save').click();
  await page.getByText('Changes saved.').waitFor();
  assert.deepEqual(changed,[{subject:owner,target,key:'fixture-web'}]);
  assert.equal(await page.locator('#secret').inputValue(),'');
  assert.deepEqual(errors,[]);
  console.log('Passed workspace navigation, interleaved direct messages and cross-workspace ordering, tool steps, file previews, browser focus, account settings, image drafts, model selection, first send, retry, DMs and narrow layouts.');
} finally {
  await browser.close();
}
