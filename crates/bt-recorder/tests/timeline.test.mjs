import test from 'node:test';
import assert from 'node:assert/strict';
import {model, filterEvents, buckets, timestamp, position, conversation, toolPairs, activityRows, chatLocation, reportAssignment, activityIssues, childLinks} from '../src/web/timeline.mjs';
import {validateSubmission, recordedResponse} from '../src/web/submission.mjs';

function fixture() {
  const event = (id, kind, timestamp, origin = 'source_record') => ({origin,entry:{id,kind,timestamp,title:kind,text:kind,call_id:null}});
  return {task:{root:'root',members:[
    {session_id:'child',parent:'root',identity:{task_name:'/root/implement'}},
    {session_id:'root',parent:null,identity:{}}
  ]},sessions:[
    {session_id:'child',events:[event('a','tool_call','2026-10-29T00:00:02Z'),event('b','tool_result',null),event('c','metadata','2025-01-01T00:00:00Z','inherited_context')]},
    {session_id:'root',events:[event('a','user','2026-10-29T00:00:00Z'),event('b','assistant','2026-10-29T00:00:03Z')]}
  ]};
}
test('root and descendants share a time axis; untimed evidence stays visible', () => {
  const view = model(fixture());
  assert.deepEqual(view.sessions.map(s => [s.session_id,s.depth,s.label]),[['root',0,'Main session'],['child',1,'implement']]);
  assert.equal(view.duration,3000);
  assert.equal(view.events.at(-1).entry.kind,'tool_result');
  assert.equal(view.events.at(-1).time,null);
  assert.equal(new Set(view.events.map(e => e.key)).size,5);
  const visible = filterEvents(view.events);
  assert.equal(visible.length,4);
  assert.equal(filterEvents(view.events,{kind:'all',inherited:true}).length,5);
  assert.equal(filterEvents(view.events,{kind:'tools',session:'child',search:'tool_result'})[0].time,null);
  const grouped = buckets(visible,view.start,view.end);
  assert.equal(grouped.flat().length,3);
  assert.equal(position(visible.at(-1),view.start,view.end),null);
});
test('no timestamp is invented; a zero-duration task still has usable positions', () => {
  assert.equal(timestamp('2026-10-29'),null); assert.equal(timestamp('nonsense'),null);
  assert.equal(timestamp('2026-10-29T00:00:00-07:00'),Date.parse('2026-10-29T07:00:00Z'));
  const data=fixture(); for (const s of data.sessions) for (const e of s.events) e.entry.timestamp=null;
  const view=model(data); assert.equal(view.start,null); assert.equal(view.duration,null);
  assert.equal(filterEvents(view.events).length,4); assert.equal(buckets(view.events,null,null).length,0);
  assert.equal(position({time:42},42,42),50);
});
test('dense lanes retain every event in selectable buckets', () => {
  const events = Array.from({length:20000},(_,i) => ({time:i,key:String(i)}));
  const groups=buckets(events,0,20000);
  assert.ok(groups.length<=181); assert.equal(groups.flat().length,20000);
});
test('activity is focused while all records preserves unmapped evidence', () => {
  const data = fixture();
  data.sessions[1].events.push({origin:'source_record',entry:{id:'unknown',kind:'unknown',title:'new vendor event',text:'retained',timestamp:null}});
  const view = model(data);
  assert.equal(filterEvents(view.events).length,4);
  assert.equal(filterEvents(view.events,{kind:'all',inherited:true}).length,6);
  assert.equal(filterEvents(view.events,{kind:'all',search:'retained'}).length,1);
});
test('submissions require a readable summary bound to this exact trace', () => {
  const hash = 'sha256:' + 'a'.repeat(64);
  const valid = {version:1,trace_snapshot_hash:hash,summary:'I fixed the bug and checked the expected outcomes.',metadata:{application_field:{value:true}}};
  assert.equal(validateSubmission(valid,hash),valid);
  for (const change of [{summary:''},{summary:' \n '},{summary:null},{summary:'a'.repeat(100001)},{version:2},{trace_snapshot_hash:'other'},{metadata:[]}])
    assert.throws(() => validateSubmission({...valid,...change},hash));
  assert.throws(() => validateSubmission({...valid,unexpected:'field'},hash));
});
test('fallback is an actual root response in source order, not a generated summary', () => {
  const data = fixture();
  data.sessions[0].events.push({origin:'source_record',entry:{id:'child-final',kind:'assistant',text:'child',timestamp:'2027-01-01T00:00:00Z'}});
  data.sessions[1].events.push({origin:'source_record',entry:{id:'late',kind:'assistant',text:'last root response',timestamp:'2024-01-01T00:00:00Z'}});
  assert.equal(recordedResponse(model(data)).entry.text,'last root response');
  for (const s of data.sessions) s.events = s.events.filter(e => e.entry.kind !== 'assistant');
  assert.equal(recordedResponse(model(data)),null);
});

test('conversation preserves source order and does not cross messages, sessions or origins', () => {
  const data = fixture();
  data.sessions[1].events.splice(1,0,
    {origin:'source_record',entry:{id:'call',kind:'tool_call',timestamp:null}},
    {origin:'source_record',entry:{id:'reason',kind:'reasoning',timestamp:'2027-01-01T00:00:00Z'}},
    {origin:'source_record',entry:{id:'result',kind:'tool_result',timestamp:'2024-01-01T00:00:00Z'}});
  const view = model(data), blocks = conversation(view.events);
  assert.deepEqual(blocks.map(b => [b.type,b.events.map(e => e.entry.id)]),[
    ['message',['a']],['activity',['call','reason','result']],['message',['b']],['activity',['a','b']],['activity',['c']]
  ]);
  assert.equal(new Set(blocks.flatMap(b => b.events.map(e => e.key))).size,view.events.length);
  assert.equal(blocks[1].events[0].time,null);
});
test('tool pairs require a unique forward match in the same session and origin', () => {
  const event = (id,kind,order,session='root',origin='source_record',call_id='same') => ({key:id,session:{session_id:session},origin,order:[0,order],entry:{kind,call_id}});
  const call=event('call','tool_call',0), result=event('result','tool_result',2);
  assert.equal(toolPairs([call,result]).get('call'),result);
  assert.equal(toolPairs([call,result]).get('result'),call);
  assert.equal(toolPairs([call]).size,0);
  assert.equal(toolPairs([result]).size,0);
  assert.equal(toolPairs([call,event('result','tool_result',-1)]).size,0);
  assert.equal(toolPairs([call,event('result','tool_result',2,'child')]).size,0);
  assert.equal(toolPairs([call,event('result','tool_result',2,'root','inherited_context')]).size,0);
  assert.equal(toolPairs([call,result,event('duplicate','tool_call',1)]).size,0);
  assert.equal(toolPairs([call,result,event('duplicate','tool_result',3)]).size,0);
  assert.equal(toolPairs([event('call','tool_call',0,'root','source_record',null),event('result','tool_result',1,'root','source_record',null)]).size,0);
  // A filtered view can still consult complete evidence, without claiming a missing result.
  const pairs = toolPairs([call,result]);
  assert.equal(pairs.get(conversation([call])[0].events[0].key),result);
});

test('native review follows exact request evidence and preserves archived health', () => {
  const data = fixture();
  const root = data.sessions[1];
  root.harness = 'belltower';
  root.health = {pending_tools:0};
  const tools = {root:{}};
  function add(id, kind, branch, request) {
    root.events.push({origin:'source_record',entry:{id,kind,title:'read',call_id:'same',text:'{}'}});
    if (branch) tools.root[id] = {branch,request};
  }
  const first = 'b3a49ada-877e-47cf-80f2-8455fb196750';
  add(first,'tool_call','main');
  add('one','tool_result','main',first);
  add('second','tool_call','main');
  add('two','tool_result','main','second');
  add('skipped','tool_result');
  add('old','tool_call','other');
  add('legacy','tool_result','other');
  const read = () => model(data,tools);
  const {events,pairs} = read();
  assert.equal(pairs.get('root/one').entry.id,first);
  assert.equal(pairs.get('root/second').entry.id,'two');
  assert.equal(pairs.get('root/old').entry.id,'legacy');
  assert.equal(pairs.has('root/skipped'),false);
  assert.equal(activityIssues(events.filter(e => e.session.session_id === 'root'),pairs).unmatched,0);
  for (const request of [first.toUpperCase(),'invalid','old','']) {
    tools.root.one.request = request;
    const view = read();
    assert.equal(view.pairs.has('root/one'),false);
    assert.equal(view.sessions[0].health.pending_tools,1);
    assert.equal(root.health.pending_tools,0);
  }
  tools.root.one.request = first;
  add('duplicate','tool_result','main',first);
  assert.equal(read().pairs.has('root/one'),false);
  assert.equal(read().pairs.has('root/duplicate'),false);
});

test('timeline destinations reveal paired results, untimed rows and later chat pages', () => {
  const event = (id,kind,n,call_id=null) => ({key:id,order:[0,n],origin:'source_record',session:{session_id:'root'},entry:{id,kind,call_id}});
  const events = Array.from({length:40},(_,i) => event(`message-${i}`,'assistant',i));
  for (let i=0;i<130;i++) events.push(event(`reason-${i}`,'reasoning',40+i));
  const call=event('call','tool_call',170,'tool'), result=event('result','tool_result',171,'tool');
  events.push(call,result);
  const pairs=toolPairs(events), blocks=conversation(events);
  assert.deepEqual(chatLocation(blocks,result,pairs),{block:40,page:1,row:130,rowKey:'call'});
  assert.equal(activityRows(blocks[40],pairs).length,131);
  assert.equal(activityRows(blocks[40],pairs).at(-1).result,result);
  assert.equal(chatLocation(blocks,event('absent','user',0),pairs),null);
  // A message between call and result prevents nesting, but never hides either.
  events.splice(-1,0,event('intervening','assistant',170.5));
  const separated=conversation(events);
  assert.equal(chatLocation(separated,result,pairs).rowKey,'result');
  assert.equal(activityRows(separated.at(-1),pairs)[0].event,result);
});

test('collapsed groups expose failed and unmatched calls without inferring completion', () => {
  const event = (id,kind,n,call_id,text='',status=null) => ({key:id,order:[0,n],origin:'source_record',session:{session_id:'root'},entry:{id,kind,call_id,text,status}});
  const events=[event('call','tool_call',0,'a'),event('result','tool_result',1,'a',JSON.stringify({exit_code:1,output:'not found'})),event('pending','tool_call',2,'b'),event('end','status',3,null,'end_turn')];
  const pairs=toolPairs(events);
  assert.deepEqual(activityIssues(events,pairs),{failed:1,unmatched:1});
  assert.deepEqual(activityIssues([events[0]],pairs),{failed:1,unmatched:0});
  assert.deepEqual(activityIssues([events[1]],pairs),{failed:1,unmatched:0});
  assert.deepEqual(activityIssues([events[3]],pairs),{failed:0,unmatched:0});
});

test('child links require explicit unique delegation results and verified parentage', () => {
  const root={session_id:'root',harness:'codex',member:{identity:{id:'native-root'}}};
  const child={session_id:'child',member:{parent:'root',identity:{id:'native-child',task_name:'/root/review'}}};
  const call={key:'call',session:root,origin:'source_record',order:[0,0],entry:{kind:'tool_call',title:'spawn_agent',call_id:'x',text:'{"task_name":"review"}'}};
  const result={key:'result',session:root,origin:'source_record',order:[0,1],entry:{kind:'tool_result',call_id:'x',text:'{"task_name":"/root/review"}'}};
  const view={sessions:[root,child],events:[call,result]};
  const links=() => childLinks(view,toolPairs(view.events));
  assert.equal(links()[0].child,child);
  result.entry.text='{"agent_id":"native-child"}'; assert.equal(links().length,1);
  result.entry.text='{"task_name":"review"}'; assert.equal(links().length,0);
  result.entry.text='{"task_name":"/root/review","agent_id":"conflicting-id"}'; assert.equal(links().length,0);
  result.entry.text='mentions /root/review'; assert.equal(links().length,0);
  result.entry.text='{"task_name":"/root/review"}'; child.member.parent='another'; assert.equal(links().length,0);
  child.member.parent='root'; view.sessions.push({...child,session_id:'duplicate'}); assert.equal(links().length,0); view.sessions.pop();
  view.events.push({...call,key:'call2',entry:{...call.entry,call_id:'y'}},{...result,key:'result2',entry:{...result.entry,call_id:'y'}});
  assert.equal(links().length,0); view.events.splice(2);
  call.origin=result.origin='inherited_context'; assert.equal(links().length,0);
  call.origin=result.origin='source_record'; root.harness='claude'; call.entry.title='Agent';
  child.member.identity.id='native-root/agent/a123';
  result.entry.text=JSON.stringify([{type:'text',text:'agentId: a123 (use SendMessage to continue)\n<usage>duration_ms: 100</usage>'}]);
  assert.equal(links()[0].child,child);
  result.entry.text=JSON.stringify([{type:'text',text:'User mentioned agentId: a123'}]); assert.equal(links().length,0);
  result.entry.text=JSON.stringify([{type:'text',text:'agentId: a123x (use SendMessage)'}]); assert.equal(links().length,0);
  call.entry.title='Bash'; assert.equal(links().length,0);
});

test('display previews bound long paragraphs and multiline output without altering source', async () => {
  const {textPreview} = await import('../src/web/submission.mjs');
  assert.deepEqual(textPreview('Short message'),{text:'Short message',truncated:false});
  const source='line\n'.repeat(1000);
  const preview=textPreview(source,1200,6);
  assert.equal(preview.text,'line\n'.repeat(5)+'line…');
  assert.equal(preview.truncated,true);
  assert.equal(source.length,5000);
  assert.deepEqual(textPreview('abc😀def',4,8),{text:'abc…',truncated:true});
  assert.deepEqual(textPreview('abc😀def',5,8),{text:'abc😀…',truncated:true});
  assert.deepEqual(textPreview('123456',6,8),{text:'123456',truncated:false});
  assert.equal(textPreview('x'.repeat(100000)).text.length,701);
});

test('child labels use recorded delegation names only after a unique link', () => {
  const data = fixture();
  data.task.members[0].identity = {id:'native-root/agent/a123'};
  data.task.members[1].identity = {id:'native-root'};
  data.sessions.forEach(s => s.harness = 'claude');
  const call = {origin:'source_record',entry:{id:'spawn',kind:'tool_call',title:'Agent',call_id:'x',text:JSON.stringify({description:'Implement summarize.py fix',prompt:'Do not use this prompt as a label'})}};
  const result = {origin:'source_record',entry:{id:'spawn-result',kind:'tool_result',call_id:'x',text:JSON.stringify([{type:'text',text:'agentId: a123 (use SendMessage)'}])}};
  data.sessions[1].events.push(call,result);
  const label = () => model(data).sessions[1].label;
  const original = JSON.stringify(data);
  assert.equal(label(),'Implement summarize.py fix');
  assert.equal(JSON.stringify(data),original);
  call.entry.title = 'Task';
  call.entry.text = JSON.stringify({name:'review',description:'Review summarize.py against rubric'});
  assert.equal(label(),'review');
  data.task.members[0].identity.task_name = '/root/explicit';
  assert.equal(label(),'explicit');
  delete data.task.members[0].identity.task_name;
  for (const text of ['broken','null','[]','{"description":42}','{"name":" ","prompt":"review"}']) {
    call.entry.text = text; assert.equal(label(),'Child 1');
  }
  call.entry.text = '{"description":"Review summarize.py against rubric"}';
  result.entry.text = 'No explicit child identity'; assert.equal(label(),'Child 1');
  result.entry.text = JSON.stringify([{type:'text',text:'agentId: a123 (use SendMessage)'}]);
  data.sessions[1].events.push({...call,entry:{...call.entry,id:'spawn2',call_id:'y'}},{...result,entry:{...result.entry,id:'result2',call_id:'y'}});
  assert.equal(label(),'Child 1');
});

test('search highlights literal terms with original Unicode offsets', async () => {
  const {matchRanges} = await import('../src/web/submission.mjs');
  assert.deepEqual(matchRanges('Tool tool TOOL','tool'),[[0,4],[5,9],[10,14]]);
  assert.deepEqual(matchRanges('İ Tool','tool'),[[2,6]]);
  assert.deepEqual(matchRanges('a.*b a12b','a.*b'),[[0,4]]);
  assert.deepEqual(matchRanges('<script> [x]','[x]'),[[9,12]]);
  assert.deepEqual(matchRanges('anything','  '),[]);
  assert.deepEqual(matchRanges('banana','ana'),[[1,4]]);
});
test('search reveals matches beyond both character and line previews', async () => {
  const {searchPreview} = await import('../src/web/submission.mjs');
  for (const text of ['a'.repeat(2000)+' NEEDLE end','line\n'.repeat(40)+'Needle end']) {
    const preview=searchPreview(text,'needle');
    assert.match(preview.text,/needle/i); assert.equal(preview.truncated,true);
    assert.ok(preview.text.length<=701);
  }
  assert.deepEqual(searchPreview('short tool output','tool'),{text:'short tool output',truncated:false});
  assert.deepEqual(searchPreview('short tool output','missing'),{text:'short tool output',truncated:false});
});

test('a recorded report between sessions stays in the conversation between tool groups', () => {
  const {events} = model(fixture());
  const tool = events.find(e => e.entry.kind === 'tool_call');
  const report = {...tool, peer:{label:'Reviewer'}, entry:{kind:'status',title:'Received · Progress'}};
  assert.deepEqual(conversation([tool,report,tool]).map(b => b.type), ['activity','message','activity']);
});

test('automatic report links retain each local original across pages', () => {
  const session = {session_id:'root'};
  const peer = {session_id:'child'};
  const make = (id, order, title, extra) => ({key:'root/'+id, order:[0,order], session,
    origin:'source_record', entry:{id, title, text:'Same text'}, ...extra});
  const instruction = make('first-instruction', 0, 'Sent · Instruction', {peer});
  const question = make('second-question', 1, 'Sent · Question', {peer});
  const marked = (id, order, request, branch = 'root-branch') =>
    make(id, order, 'Received · Result', {peer,
      report:{message_id:'assistant-reply', request_event_id:request, branch_id:branch, source_branch_id:'child-branch', turn_id:'work'}});
  const first = marked('first-result', 2, instruction.entry.id);
  const explicit = make('explicit', 3, 'Received · Result', {peer});
  const second = marked('second-result', 4, question.entry.id);
  const otherBranch = marked('different-branch', 5, question.entry.id, 'other');
  const unrelated = {...question, session:{session_id:'unrelated'}};
  const events = [instruction, question, first, explicit, second, otherBranch];
  const blocks = conversation(events);

  assert.deepEqual(blocks.map(block => block.events.map(e => e.entry.id)),
    [['first-instruction'], ['second-question'], ['first-result', 'second-result'], ['explicit'], ['different-branch']]);
  const original = reportAssignment([unrelated, ...events], second);
  assert.equal(original, question);
  assert.equal(chatLocation(blocks, original, new Map(), 1).page, 1);
  assert.equal(chatLocation(blocks, second, new Map(), 1).page, 2);
  assert.equal(reportAssignment([unrelated], second), undefined);
});
