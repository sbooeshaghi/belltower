import {appendChunk, conversation} from '../src/workspace/thread.mjs';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import {imageInput, agentActivity, fixedRate, routeRange, formatRange, tokenPrice, reasoningCoverage, modelRawReasoning, providerReasoning, usagePrice, taskUsage, sortedRows, modelFeatures, modelLatency, modelModality, modelRate, liveClient, mentionsAgent, wireTime} from '../src/workspace/live.mjs';

test('the event stream resumes from the last applied event after disconnect', async t => {
  const requests = [];
  const abort = new AbortController();
  const encoder = new TextEncoder();
  const frame = id => `id: ${id}\r\nevent: message.appended\r\ndata: ${JSON.stringify({
    id, event:'message.appended', data:{seq_id:id, payload:{MessageAppended:{}}}
  })}\r\n\r\n`;
  t.mock.method(globalThis, 'fetch', async (path, {headers}) => {
    requests.push({path, headers});
    const data = requests.length === 1 ? ': keepalive\r\n\r\n' + frame(4) : frame(4) + frame(8);
    return new Response(new ReadableStream({
      start(controller) {
        controller.enqueue(encoder.encode(data.slice(0, 20)));
        controller.enqueue(encoder.encode(data.slice(20)));
        controller.close();
      }
    }));
  });
  const received = [];
  const statuses = [];
  await liveClient('fixture-token').watch('task', null, abort.signal, event => {
    received.push(event.seq_id);
    if (event.seq_id === 8) abort.abort();
  }, status => statuses.push(status));
  assert.deepEqual(received, [4, 8]);
  assert.deepEqual(statuses, ['Live', 'Reconnecting…', 'Live']);
  assert.equal(requests[0].path, '/sessions/task/events/stream');
  assert.equal(requests[0].headers.Authorization, 'Bearer fixture-token');
  assert.equal(requests[1].headers['Last-Event-ID'], '4');
});

test('wire timestamps use UTC ordinal days and retain fractions', () => {
  assert.deepEqual(wireTime(new Date('2024-03-01T01:02:03.456Z')), [2024, 61, 1, 2, 3, 456000000, 0, 0, 0]);
});

test('only explicit mentions in prose call the shared agent', () => {
  for (const text of ['@agent help', 'please @Agent, check', 'hi @agent!', 'hello\n@agent']) assert.ok(mentionsAgent(text), text);
  for (const text of ['email a@agent.com', '@agent.example', '@agents', 'type `@agent` here', '```\n@agent do work\n```']) assert.equal(mentionsAgent(text), false, text);
});

test('the shared activity indicator follows native events through completion or failure', () => {
  let state = '';
  for (const [payload, expected] of [
    [{TurnStarted:{}}, 'Starting'], [{CompletionRequested:{}}, 'Contacting model'],
    [{CompletionChunk:{deltas:[{AppendReasoning:{text:'x'}}]}}, 'Thinking'],
    [{CompletionChunk:{deltas:[{AppendText:{text:'ok'}}]}}, 'Writing'],
    [{ToolCallRequested:{tool_name:'read'}}, 'Using read'], [{ToolApprovalRequested:{}}, 'Awaiting approval'],
    [{ToolExecutionFinished:{}}, ''], [{CompletionRequested:{}}, 'Contacting model'],
    [{SessionError:{}}, ''], [{TurnFinished:{}}, '']
  ]) {
    state = agentActivity(state, {payload});
    assert.equal(state, expected);
  }
});

test('historic replies keep the model that produced each turn', () => {
  const event = (turn_id,payload) => ({turn_id,payload});
  const message = {role:'Assistant', parts:[{Text:{text:'Answer'}}]};
  const blocks = conversation([
    event('one',{CompletionRequested:{model:'first'}}),event('one',{MessageAppended:{message}}),
    event('two',{CompletionRequested:{model:'second'}}),event('two',{MessageAppended:{message}}),
    event(null,{MessageAppended:{message}})
  ]);
  assert.deepEqual(blocks.map(b => b.model),['first','second',undefined]);
});

test('a labeled summary is separate from disclosed reasoning and from the answer, live and recorded', () => {
  const fields = [{text:'Summary of the check.', summary:true}, {text:'Visible text.'},
    {redacted:true, text:'hidden'}, {opaque_replay:{signature:'opaque'}}];
  const deltas = fields.map(data => ({AppendReasoning:data})).concat({AppendText:{text:'1081'}});
  const chunk = {turn_id:'turn', payload:{CompletionChunk:{llm_call_ordinal:1, deltas}}};
  const partial = appendChunk(null, chunk);
  assert.equal(partial.summary, 'Summary of the check.');
  assert.equal(partial.reasoning, 'Visible text.');
  const parts = fields.map(data => ({Reasoning:data})).concat({Text:{text:'1081'}});
  const blocks = conversation([chunk, {turn_id:'turn', payload:{MessageAppended:{message:{role:'Assistant', parts}}}}]);
  assert.deepEqual(blocks.map(b => [b.type, b.summary, b.text]), [
    ['reasoning', false, partial.reasoning], ['reasoning', true, partial.summary], ['message', undefined, '1081']
  ]);
});

test('live replies keep all text separate from visible reasoning through commit and the next call', () => {
  const chunk = (ordinal, ...deltas) => ({turn_id:'turn',payload:{CompletionChunk:{llm_call_ordinal:ordinal, deltas}}});
  const hidden = {AppendReasoning:{redacted:true, text:'private'}};
  const visible = {AppendReasoning:{redacted:false, text:'Checking units.'}};
  const answer = 'Measured concentration. '.repeat(80);
  assert.equal(appendChunk(null, chunk(1, hidden)), null);
  let partial = appendChunk(null, chunk(1, visible, {AppendText:{text:answer}}));
  partial = appendChunk(partial, chunk(1, hidden, {AppendText:{text:'Done.'}}));
  const committed = {turn_id:'turn',payload:{MessageAppended:{message:{role:'Assistant',parts:[
    {Reasoning:hidden.AppendReasoning}, {Reasoning:visible.AppendReasoning}, {Text:{text:answer+'Done.'}}
  ]}}}};
  const [reasoning, reply] = conversation([chunk(1, visible), committed]);
  assert.equal(reasoning.type, 'reasoning');
  assert.equal(reasoning.ordinal, partial.ordinal);
  assert.equal(reasoning.text, 'Checking units.');
  assert.equal(partial.reasoning, reasoning.text);
  assert.equal(partial.text, answer+'Done.');
  assert.equal(reply.text, partial.text);
  assert.equal(appendChunk(partial, chunk(2, {AppendRefusal:{text:'Unavailable.'}})).text, 'Unavailable.');
});

test('people mentions keep their identity and leave agent dispatch explicit', async () => {
  const {mentionOptions, mentionParts} = await import('../src/workspace/mentions.mjs');
  const choices = mentionOptions([
    {subject:'0000-0002-0000-0001',name:'Ada Lane'},
    {subject:'0000-0002-0000-0002',name:'Lee'},
    {subject:'0000-0002-0000-0003',name:'Lee'},
    {subject:'Agent',name:'Agent'}
  ]);
  assert.equal(choices[0].alias,'@Ada_Lane');
  assert.equal(choices[1].alias,choices[1].token);
  assert.notEqual(choices[1].alias,choices[2].alias);
  const encode = text => mentionParts(text,choices).map(part => part.target?.token ?? part.text).join('');
  assert.equal(encode('Hi @Ada_Lane, `@Ada_Lane`'), 'Hi @0000-0002-0000-0001, `@Ada_Lane`');
  assert.equal(encode('email x@Ada_Lane and @Ada_Laneway'), 'email x@Ada_Lane and @Ada_Laneway');
  assert.equal(mentionsAgent(encode('@[Agent] and @Ada_Lane')),false);
  assert.equal(mentionsAgent(encode('@Ada_Lane and @agent')),true);
  assert.equal(mentionParts(choices[0].token,choices)[1].target.name,'Ada Lane');
});

test('catalog rates distinguish zero, fractional, missing and variable prices', () => {
  assert.equal(modelRate('0'), '$0');
  assert.equal(modelRate('6e-8'), '$0.06');
  for (const value of [null, '', '-1', 'unknown']) assert.equal(modelRate(value), '—');
  assert.equal(modelFeatures(null), '');
  assert.equal(modelFeatures({reasoning:true, input_modalities:['text','image'], output_modalities:['text'],
    context_tokens:131072}), 'text, image → text · Reasoning controls listed');
  assert.equal(modelModality({input_modalities:[],output_modalities:[]}), '');
  assert.equal(modelModality({input_modalities:['image'],output_modalities:[]}), 'image → —');
  assert.equal(modelLatency(245.5), '246 ms');
  assert.equal(modelLatency(1505), '1.51 s');
  assert.equal(modelLatency(0), '0 ms');
  for (const value of [undefined, null, -1]) assert.equal(modelLatency(value), '—');
});

test('a leading person mention addresses the team; an explicit agent mention can also invoke the model', async () => {
  const {addressesPerson, mentionParts, mentionOptions} = await import('../src/workspace/mentions.mjs');
  const people = mentionOptions([{name:'Fil',subject:'fil'}]);
  const team = text => addressesPerson(mentionParts(text,people)) && !mentionsAgent(text);
  assert.equal(team('prove the result'),false);
  assert.equal(team('@Fil, check my work'),true);
  assert.equal(team('review the work by @Fil'),false);
  assert.equal(team('@Fil ask @agent to prove it'),false);
  assert.equal(team('`@Fil` appears in a file'),false);
});

test('opening the model picker twice shares one inventory request', async t => {
  let count = 0;
  t.mock.method(globalThis,'fetch',async () => {
    count++; return Response.json({connections:[{probe_ready:true,models:[]}]});
  });
  const client = liveClient('test');
  const [a,b] = await Promise.all([client.catalog('one'),client.catalog('one')]);
  assert.deepEqual(a,b);
  assert.deepEqual(client.catalog('one'),a);
  await client.catalog('two');
  assert.equal(count,2);
});

test('the transcript distinguishes a recovered summary failure from a failed answer', () => {
  const event = payload => ({turn_id:'t', payload});
  const error = ordinal => event({CompletionFinished:{llm_call_ordinal:ordinal, finish_reason:'Error'}});
  const fallback = event({ContextCompacted:{reason:'token_budget; summary=fallback_digest'}});
  const [summary, reply] = conversation([error(0), fallback, error(2)]);
  assert.equal(summary.type, 'notice');
  assert.match(summary.text, /turn continued/);
  assert.equal(reply.type, 'failure');
  assert.equal(conversation([error(0)])[0].type, 'failure');
  const legacy = event({SessionError:{message:'provider error: context summary ended with MaxTokens; continuing with a deterministic digest'}});
  assert.equal(conversation([error(0), legacy, fallback]).length, 1);
  assert.equal(conversation([fallback])[0].type, 'notice');
});

test('the answer keeps its call model when an endpoint is recorded later or a summary uses another model', () => {
  const ev = payload => ({turn_id:'t', payload});
  const msg = ev({MessageAppended:{message:{role:'Assistant', parts:[{Text:{text:'Answer'}}]}}});
  const first = ev({CompletionRequested:{model:'answer',llm_call_ordinal:1}});
  const maintenance = ev({CompletionRequested:{model:'summary',llm_call_ordinal:0}});
  const end = ev({CompletionFinished:{model:'answer',serving_provider:'Endpoint',llm_call_ordinal:1}});
  assert.equal(conversation([first, maintenance, msg, end])[0].model, 'answer · Endpoint');
  assert.equal(appendChunk(null, ev({CompletionChunk:{llm_call_ordinal:0,deltas:[{AppendText:{text:'internal'}}]}})), null);
  assert.equal(appendChunk(null, ev({CompletionChunk:{llm_call_ordinal:1,deltas:[{AppendText:{text:'hi'}}]}}),'answer').model,'answer');
});

test('image-only posts stay visible and the composer hashes the original bytes', async () => {
  const bytes = await readFile(new URL('../../../fixtures/images/pixel.gif', import.meta.url));
  const file = new File([bytes], 'figure.gif', {type:'image/gif'});
  const image = await imageInput(file);
  assert.equal(image.data, bytes.toString('base64'));
  assert.equal(image.hash,'sha256:' + createHash('sha256').update(bytes).digest('hex'));
  const {hash, media_type} = image;
  const message = {role:'User',participant:'Ada',parts:[{Image:{image:{hash,media_type}}}]};
  const blocks = conversation([{payload:{MessageAppended:{message}}}]);
  assert.equal(blocks[0].author, 'Ada');
  assert.deepEqual(blocks[0].images, [{hash,media_type}]);
  await assert.rejects(imageInput(new File(['text'], 'x.svg', {type:'image/svg+xml'})));
});

test('picker sorts numeric prices in either direction with unavailable rates last', () => {
  const routes = [{p:'0.00001'},{p:null},{p:'0'},{p:'0.000002'},{p:'-1'}];
  const prices = descending => sortedRows(routes, row => fixedRate(row.p), descending).map(r => r.p);
  assert.deepEqual(prices(false), ['0','0.000002','0.00001',null,'-1']);
  assert.deepEqual(prices(true), ['0.00001','0.000002','0',null,'-1']);
  assert.equal(formatRange(routeRange(routes,'p'), tokenPrice),'$0–$10');
  assert.equal(formatRange(routeRange(routes,'missing'), tokenPrice),'—');
});

test('reports known, estimated, partial, zero and small USD charges', () => {
  const cost = (calls, reported_cost_calls, unpriced_calls, cost_usd) =>
    usagePrice({calls, reported_cost_calls, unpriced_calls, cost_usd});
  assert.equal(cost(92, 92, 0, 3.1360765232), '$3.14');
  assert.equal(cost(2, 1, 0, 1), '~$1.00');
  assert.equal(cost(2, 1, 1, 0), '$0.00 + unpriced calls');
  assert.equal(cost(1, 1, 0, 0.00019), '$0.00019');
  assert.equal(cost(3, 0, 3, 0), 'Cost unavailable');
});

test('compares route medians and token limits without filling missing measurements', () => {
  const field = 'latency_p50_ms';
  const range = rows => formatRange(routeRange(rows.map(ms => ({[field]:ms})), field), modelLatency);
  assert.equal(range([null,-1]), '—');
  assert.equal(range([0,null,0]), '0 ms');
  assert.equal(range([null,112,1450]), '112 ms–1.45 s');
  const routes = [{context_tokens:8192,max_output_tokens:4096}, {context_tokens:163840}, {max_output_tokens:null}];
  assert.deepEqual(routeRange(routes,'context_tokens'), [8192,163840]);
  assert.deepEqual(routeRange(routes,'max_output_tokens'), [4096,4096]);
});

test('only observed reasoning text earns Yes, with separate mixed, summary and unknown provider results', () => {
  const c = {sampled:41,readable:40,text:39,summary:1,without_readable:2,inconclusive:1,observed_through:'2026-12-03'};
  assert.equal(modelRawReasoning(c), 'Yes');
  assert.equal(modelRawReasoning({...c,text:0}), null);
  assert.equal(modelRawReasoning({...c,text:0,inconclusive:0}), 'No');
  assert.equal(modelRawReasoning({sampled:1, text:0, summary:0, without_readable:1, inconclusive:0}), 'No');
  assert.equal(modelRawReasoning(null), null);
  assert.equal(modelRawReasoning({sampled:0}), null);
  assert.match(reasoningCoverage(c), /41 named providers.*2026-12-03.*39 with reasoning text.*1 with a labeled summary.*1 inconclusive/);
  for (const [form, label] of Object.entries({text:'Raw', summary:'Summary', none_readable:'None',
    text_or_none:'Raw / None', text_without_answer_or_none:'Raw / None', summary_or_none:'Summary / None',
    inconclusive:null})) assert.equal(providerReasoning(form).label, label);
  assert.equal(providerReasoning(null).label, null);
  assert.match(providerReasoning('text_without_answer_or_none').note, /empty answer/);
  assert.notEqual(providerReasoning('inconclusive').note, providerReasoning(null).note);
});

test('route lookups are shared between list and detail, expire and retry after failure', async t => {
  let now = Date.now(), calls = 0;
  t.mock.method(Date, 'now', () => now);
  t.mock.method(globalThis, 'fetch', async (url) => {
    calls++;
    assert.match(url, /\/models\/connections\/one\/endpoints\?model=lab%2Fa/);
    return calls === 3 ? new Response('',{status:503}) : Response.json({endpoints:[{provider:'P'}]});
  });
  const live = liveClient('token');
  const first = await Promise.all([live.endpoints('one','lab/a'),live.endpoints('one','lab/a')]);
  assert.deepEqual(first[0], first[1]);
  assert.equal(calls,1);
  now += 300001;
  assert.deepEqual(await live.endpoints('one','lab/a'), first[0]);
  assert.equal(calls,2);
  now += 300001;
  await assert.rejects(live.endpoints('one','lab/a'));
  assert.deepEqual(await live.endpoints('one','lab/a'), first[0]);
  assert.equal(calls,4);
});

test('the task row includes every session once and preserves gaps in provider evidence', () => {
  const root = {toolCount:4,usage:{calls:2,tokens:1500,cost_usd:0.002,reported_cost_calls:1,
    unpriced_calls:1,calls_without_usage:1,turn_duration_ms:86400000,models:['shared']}};
  const child = {toolCount:3,usage:{calls:1,tokens:234,cost_usd:0,reported_cost_calls:1,
    unpriced_calls:0,turn_duration_ms:3661000,models:['shared']}};
  assert.deepEqual(taskUsage([root,child]).map(([label]) => label),[
    '1,734+ tks ($0.002 + unpriced calls)','1d 1h 1m 1s','7 tools','1 model','1 subagent'
  ]);
  assert.equal(taskUsage([root,{}]),null);
  assert.equal(taskUsage([root, {usage: child.usage}])[2][0], 'Tools unreported');
});
