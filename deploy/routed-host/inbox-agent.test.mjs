import assert from 'node:assert/strict';
import {after, test} from 'node:test';
import {copyFile, mkdir, mkdtemp, rm, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {pathToFileURL} from 'node:url';

// Mirror the router's module layout. Only the TLS endpoint is a fixture.
const dir = await mkdtemp(tmpdir()+'/inbox-agent-');
after(() => rm(dir,{recursive:true,force:true}));
await mkdir(dir+'/assets');
for (const file of ['inbox-agent.mjs','home.mjs']) await copyFile(new URL(file,import.meta.url),dir+'/'+file);
for (const file of ['live.mjs','thread.mjs']) {
  await copyFile(new URL('../../crates/bt-web/src/workspace/'+file,import.meta.url),dir+'/assets/'+file);
}
await writeFile(dir+'/transport.mjs','export const openWorkspaceSession = (...args) => globalThis.openHost(...args)');
const {connectAgent} = await import(pathToFileURL(dir+'/inbox-agent.mjs'));

const login = {pin:'a'.repeat(64),subject:'orcid',connection:'login'};
const account = {subject:'mac-owner',orcid:login.subject};
const space = 'lab', id = crypto.randomUUID(), branch = crypto.randomUUID(), operation = crypto.randomUUID();
const task = {space,id,branch,operation};
const input = {space,operation,prompt:'Summarize the assay',createdAt:Date.now(),project:'runs/β',model:{connection_id:'local',model_id:'small'}};

function fixture(t,{owner=account.subject,events=[],pending=[],sources=[],shared=false} = {}) {
  const posts = [], requests = [], cursors = [];
  globalThis.document = {cookie:'__Host-opensci-view=login'};
  t.after(() => { delete globalThis.document; delete globalThis.openHost; });
  t.mock.method(globalThis,'fetch',async path => {
    if (path === '/connect/desktop/account') return Response.json({...login,hosts:[{pin:login.pin,online:true}]});
    assert.equal(path,'/connect/hosts/'+login.pin);
    return Response.json({certificate:'public',connection:login.connection});
  });
  globalThis.openHost = async (pin,peer) => {
    assert.equal(pin,login.pin);
    assert.equal(peer.certificate,'public');
    return {account,async request(path,options) {
      options.signal?.throwIfAborted();
      assert.equal(options.headers['X-Belltower-Participant'],account.subject);
      requests.push(path);
      if (path === '/api/workspace') return Response.json({project_root:'/lab',hosted:{space,account,
        host_owner:{subject:owner},project_folders:true,connection_id:'local',
        spaces:[{id:space,name:'Lab',owner},{id:'shared',owner:'other'}]}});
      assert.ok(path.startsWith('/w/lab/'));
      if (path === '/w/lab/connections' || path === '/w/lab/connections?refresh=true')
        return Response.json({connections:[{id:'local',default_model:'small'}]});
      if (path === '/w/lab/models/connections/local') return Response.json({connections:[{models:[{model_id:'large'}]}]});
      if (path === '/w/lab/models/connections/local/endpoints?model=small') {
        const revision=requests.filter(s=>s===path).length;
        return Response.json({endpoints:[{tag:'alternate',retention_policy:{revision}}]});
      }
      if (path.startsWith('/w/lab/projects?')) return Response.json({folders:['.belltower','runs'],after:'next'});
      if (path.startsWith('/w/lab/sessions/')) {
        assert.ok(path.includes('private=1'));
        if (shared) return new Response('Open this task on the host.',{status:403});
      }
      if (path === '/w/lab/sessions/'+id+'/events/stream?private=1') {
        const cursor = options.headers['Last-Event-ID'];
        cursors.push(cursor);
        return new Response(events.filter(e => e.seq_id > Number(cursor ?? 0))
          .map(data => 'data: '+JSON.stringify({data})+'\n\n').join(''));
      }
      if (path === '/w/lab/sessions/'+id+'/approvals?private=1') return Response.json(pending);
      if (path === '/w/lab/sessions/'+id+'/location?private=1')
        return Response.json({root_session_id:id,active_branch_id:branch});
      for (const event of sources) {
        const suffix = event.session_id === id ? '' : '&private_root='+id;
        if (path === '/w/lab/sessions/'+event.session_id+'/chat/events/'+event.event_id+'?private=1'+suffix)
          return Response.json(event);
      }
      const body=JSON.parse(options.body);
      posts.push([path,body]);
      if (body.picker_retention?.revision === 1)
        return Response.json({code:'protocol',message:'Stale route.'},{status:409});
      if (path === '/w/lab/sessions') return Response.json({session:{session_id:id,settings_revision_id:7},branch:{branch_id:branch}});
      if (path === '/w/lab/sessions/'+id+'?expected_settings_revision=7&private=1') return Response.json({session:{settings_revision_id:8}});
      return Response.json({session_id:id,branch_id:branch,outcome:'dispatched'});
    }};
  };
  return {posts,requests,cursors};
}

test('a credential change refreshes the host catalog on the next access',async t => {
  const {requests} = fixture(t);
  const host = await connectAgent(login);
  await host.options();
  host.credentialsChanged();
  await host.options();
  await host.options();
  assert.deepEqual(requests.slice(-3),['/w/lab/connections','/w/lab/connections?refresh=true','/w/lab/connections']);
});

test('owned host, private folder and stable create/send receipts, including an explicit retry',async t => {
  const {posts} = fixture(t);
  const host = await connectAgent(login);
  const options = await host.options();
  assert.deepEqual(options.spaces,[{id:space,name:'Lab',host_folders:false,native:false}]);
  assert.equal(options.models.connections[0].default_model,'small');
  assert.equal((await options.models.catalog('local')).connections[0].models[0].model_id,'large');
  const page=await options.listProjects('','');
  assert.ok(page.folders.includes('runs'));
  assert.equal(page.after,'next');
  await assert.rejects(host.create({...input,space:'shared'}));
  await assert.rejects(host.create({...input,createdAt:undefined}));
  assert.equal(posts.length,0);
  const link = await host.create({...input,onCreated:async value => {
    assert.deepEqual(value,{space,id,branch,settingsRevision:7});
    assert.equal(posts.length,1);
  }});
  await host.send({...link,...input});
  assert.deepEqual(posts[0][1],{request_id:operation,display_name:'Agent task',account_task:true,audience:[],project:'runs/β',...input.model});
  assert.deepEqual(posts[1],posts[2]);
  assert.ok(posts[1][0].endsWith('/message?expected_settings_revision=7&private=1'));
  assert.equal(posts[1][1].message.message_id,operation);
  document.cookie = '';
  await assert.rejects(host.send({...link,...input}));
  assert.equal(posts.length,3);
});

test('a chosen provider route applies before the first message reaches the host', async t => {
  const {posts} = fixture(t);
  const host = await connectAgent(login);
  const model = {...input.model,provider_endpoint:'alternate',picker_retention:'session'};
  await host.create({...input,model});
  assert.deepEqual(posts[1],['/w/lab/sessions/'+id+'?expected_settings_revision=7&private=1',{reset_model_to_default:false,...model,branch_id:branch}]);
  assert.equal(posts[2][1].message.message_id,operation);
  assert.ok(posts[2][0].endsWith('/message?expected_settings_revision=8&private=1'));
});

test('a refused route refreshes its disclosure on reselection before any prompt',async t => {
  const {posts}=fixture(t);
  const host=await connectAgent(login);
  async function selectRoute() {
    const {models}=await host.options();
    const [route]=await models.endpoints('local','small');
    return {...input.model,provider_endpoint:route.tag,picker_retention:route.retention_policy};
  }
  const model=await selectRoute();
  assert.deepEqual(await selectRoute(),model);
  await assert.rejects(host.create({...input,model}),{code:'settings_changed'});
  assert.equal(posts.filter(([,body])=>body.message).length,0);
  const next=await selectRoute();
  assert.equal(next.picker_retention.revision,2);
  await host.create({...input,model:next});
  assert.equal(posts.filter(([,body])=>body.message).length,1);
});

test('host defaults omit the model and project, and a failed link write cannot start work',async t => {
  const {posts} = fixture(t);
  const host = await connectAgent(login);
  await assert.rejects(host.create({...input,model:null,project:null,onCreated() { throw new Error('Storage full'); }}),/Storage full/);
  assert.equal(posts.length,1);
  assert.deepEqual(posts[0][1],{request_id:operation,display_name:'Agent task',account_task:true,audience:[]});
});

test('a host that recognizes the account as a guest cannot accept a prompt',async t => {
  const {posts} = fixture(t,{owner:'other'});
  await assert.rejects(connectAgent(login),/own/);
  assert.equal(posts.length,0);
});

function journal() {
  const events = [];
  const add = (turn_id,payload,extra) => events.push({session_id:id,branch_id:branch,turn_id,payload,
    seq_id:events.length+1,event_id:crypto.randomUUID(),...extra});
  const user = {role:'User',message_id:operation,participant:account.subject};
  const assistant = text => ({MessageAppended:{message:{role:'Assistant',parts:[{Reasoning:{text:'secret'}},{Text:{text}}]}}});
  return {events,add,user,assistant};
}

test('journal replay follows the requested turn through approvals and input, exposing only the final reply',async t => {
  const {events,add,user,assistant} = journal();
  const first = crypto.randomUUID(), resumed = crypto.randomUUID(), last = crypto.randomUUID();
  const call = {tool_name:'shell',call_id:'shell-id',arguments:{command:'ls'}};
  const ask = {tool_name:'ask',call_id:'ask-id',arguments:{question:'Which run?',choices:['A','B']}};
  add(first,{MessageAppended:{message:{...user,message_id:crypto.randomUUID()}}});
  add(first,assistant('earlier reply'));
  add(first,{TurnFinished:{status:'completed'}});
  add(first,{MessageAppended:{message:user}});
  add(first,{TurnStarted:{source:'UserMessage'}});
  add(first,assistant('progress'));
  add(first,{ToolCallRequested:call});
  add(first,{ToolApprovalRequested:call});
  add(first,{TurnFinished:{status:'awaiting_approval'}});
  add(resumed,{TurnStarted:{source:'ApprovalResume',resumed_from_call_id:call.call_id}});
  add(resumed,{ToolApprovalResolved:call});
  add(resumed,{ToolExecutionFinished:call});
  add(resumed,{ToolCallRequested:ask});
  add(resumed,{TurnFinished:{status:'awaiting_input'}});
  add(last,{TurnStarted:{source:'InputResume',resumed_from_call_id:ask.call_id}});
  add(last,{ToolExecutionFinished:ask});
  add(last,assistant('answer'));
  const answer = {id:events.at(-1).event_id,text:'answer',model:null};
  add(last,assistant('unrelated branch'),{branch_id:crypto.randomUUID()});
  add(last,assistant('child agent'),{session_id:crypto.randomUUID()});
  add(last,{TurnFinished:{status:'completed'}});
  const {posts} = fixture(t,{events});
  const host = await connectAgent(login);
  for (let replay=0;replay<2;replay++) {
    const updates = [];
    await host.watch({...task,signal:AbortSignal.timeout(2000),onUpdate:update => updates.push(update)});
    assert.ok(updates.every(u => u.operation === operation));
    assert.deepEqual(updates.filter(u => u.answer).map(u => u.answer),[answer]);
    assert.equal(updates.at(-1).terminal,'completed');
    assert.equal(posts.length,0);
    if (!replay) continue;
    const approval = updates.find(u => u.approvals.length).approvals[0];
    assert.deepEqual(approval.args,call.arguments);
    const question = updates.find(u => u.ask).ask;
    assert.deepEqual(question.choices,ask.arguments.choices);
    assert.throws(() => host.approve({...task,branch:crypto.randomUUID(),approval,approved:true}));
    await host.approve({...task,approval,approved:false});
    await host.answer({...task,ask:question,response:'B'});
    await host.stop({...task,turn:last});
    assert.ok(posts[0][0].endsWith('/approve?private=1'));
    assert.ok(posts[1][0].endsWith('/answer?private=1'));
    assert.equal(posts[0][1].request_seq,8);
    assert.equal(posts[0][1].decision.Denied.scope,'Once');
    assert.equal(posts[1][1].request_seq,13);
    assert.equal(posts[2][1].turn_id,last);
  }
});

test('failed work and dropped queued prompts never publish partial answers',async t => {
  const {events,add,user,assistant} = journal();
  const {posts} = fixture(t,{events});
  const host = await connectAgent(login);
  for (const terminal of ['failed','dropped','cancelled']) {
    events.length = 0;
    const turn = crypto.randomUUID();
    add(null,{SessionQueuedMessageEnqueued:{message:user}});
    add(null,{SessionQueuedMessageResolved:{queue_event_id:events[0].event_id,outcome:terminal === 'dropped' ? 'Dropped' : 'Dispatched'}});
    if (terminal !== 'dropped') {
      add(turn,{MessageAppended:{message:user}});
      add(turn,{TurnStarted:{source:'QueuedFollowUp'}});
      add(turn,assistant('partial'));
      add(turn,{TurnFinished:{status:terminal}});
    }
    const updates = [];
    await host.watch({...task,signal:AbortSignal.timeout(2000),onUpdate:u => updates.push(u)});
    assert.equal(updates.at(-1).terminal,terminal);
    assert.ok(!updates.some(u => u.answer));
  }
  assert.equal(posts.length,0);
});

test('the private answer uses the served model, excludes maintenance and rechecks its exact source',async t => {
  const {events,add,user,assistant} = journal();
  const first = crypto.randomUUID(), last = crypto.randomUUID();
  add(first,{MessageAppended:{message:user}});
  add(first,{TurnStarted:{model:'selected'}});
  add(first,{CompletionRequested:{model:'default',llm_call_ordinal:1}});
  add(first,{CompletionFinished:{model:'default',llm_call_ordinal:1,serving_provider:'lab',finish_reason:'MaxTokens'}},
    {attributes:{'gen_ai.response.model':'served'}});
  add(first,{CompletionFinished:{model:'maintenance',llm_call_ordinal:0x80000001,finish_reason:'Stop'}});
  add(first,assistant('cut short'));
  const source = events.at(-1);
  add(first,{TurnFinished:{status:'completed',finish_reason:'MaxTokens'}});
  const {cursors} = fixture(t,{events,sources:[source]});
  const host = await connectAgent(login);
  const updates = [];
  const watch = options => host.watch({...task,...options,signal:AbortSignal.timeout(2000),onUpdate:u => updates.push(u)});
  await watch();
  const result = updates.at(-1);
  assert.equal(result.reason,'MaxTokens');
  assert.deepEqual(result.answer,{id:source.event_id,text:'cut short',model:'served · lab'});
  assert.equal(result.cursor,events.at(-1).seq_id);
  await host.verifyPrivate(task,source.event_id);
  await assert.rejects(host.verifyPrivate({...task,branch:crypto.randomUUID()},source.event_id),/verify/);
  const followup = crypto.randomUUID();
  add(last,{MessageAppended:{message:{...user,message_id:followup}}});
  add(last,{TurnStarted:{model:'other'}});
  add(last,assistant('next'));
  add(last,{TurnFinished:{status:'completed',finish_reason:'Stop'}});
  await watch({operation:followup,cursor:result.cursor});
  assert.deepEqual(cursors,[undefined,String(result.cursor)]);
  assert.equal(updates.at(-1).answer.text,'next');
  assert.equal(updates.at(-1).answer.model,'other');
});

test('a task shared while disconnected cannot replay or release private answers',async t => {
  const {requests} = fixture(t,{shared:true});
  const host = await connectAgent(login);
  const updates = [];
  await host.watch({...task,signal:AbortSignal.timeout(2000),onUpdate:u => updates.push(u)});
  assert.ok(!updates.some(u => u.answer || u.terminal));
  assert.ok(requests.at(-1).endsWith('/events/stream?private=1'));
  await assert.rejects(host.verifyPrivate(task,crypto.randomUUID()),{status:403});
  await assert.rejects(host.verifyPrivate(task),{status:403});
  await assert.rejects(host.browser(task,()=>{},new AbortController().signal,()=>{}).usage(),{status:403});
});

test('reopening a private task authorizes nested decisions with exact arguments and child identity',async t => {
  const {events,add,user} = journal();
  const turn = crypto.randomUUID(), parent = crypto.randomUUID(), nested = crypto.randomUUID();
  add(turn,{MessageAppended:{message:user}});
  add(turn,{TurnStarted:{model:'selected'}});
  add(turn,{SessionSpawned:{child_session_id:parent}});
  const call = {call_id:'same',tool_name:'shell'};
  const sources = [parent,nested].map((session_id,i) => ({
    session_id,branch_id:crypto.randomUUID(),event_id:crypto.randomUUID(),
    payload:{ToolCallRequested:{...call,arguments:{command:'echo '+i}}}
  }));
  const pending = sources.map(({session_id,branch_id,event_id},i) => ({
    session_id,branch_id,event_id:crypto.randomUUID(),seq_id:30+i,
    attributes:{'tool.request_event_id':event_id},payload:{ToolApprovalRequested:call}
  }));
  const {posts} = fixture(t,{events,pending,sources});
  for (const approved of [true,false]) {
    const host = await connectAgent(login);
    const ctl = new AbortController();
    let approvals;
    await host.watch({...task,signal:AbortSignal.any([ctl.signal,AbortSignal.timeout(2500)]),onUpdate:update => {
      if (update.approvals.length) { approvals = update.approvals; ctl.abort(); }
    }});
    assert.equal(approvals.length,2);
    const approval = approvals[1];
    assert.equal(approval.id,nested);
    assert.equal(approval.args.command,'echo 1');
    assert.throws(() => host.approve({...task,id:crypto.randomUUID(),approval,approved}),/current approval/);
    await host.approve({...task,approval,approved});
    const [path,body] = posts.at(-1);
    assert.equal(path,'/w/lab/sessions/'+nested+'/approve?private=1&private_root='+id);
    assert.equal(body.branch_id,sources[1].branch_id);
    assert.equal(body.request_seq,31);
    assert.equal(body.decision[approved?'Approved':'Denied'].scope,'Once');
  }
});
