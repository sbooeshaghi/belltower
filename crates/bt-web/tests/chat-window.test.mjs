import assert from 'node:assert/strict';
import test from 'node:test';
import {bindChatSearch, materializeOnOpen, mergeChatEvents, sessionChat, snapshotPartial} from '../src/workspace/chat-window.mjs';
import {appendChunk, conversation} from '../src/workspace/thread.mjs';

function event(seq_id, payload, deferred) {
  return {event_id:'event-' + seq_id, seq_id, turn_id:'a', branch_id:'branch', session_id:'chat', payload,
    ...(deferred === undefined ? {} : {deferred})};
}

test('older pages merge by journal ID without replacing a newer exact event or losing its model', () => {
  const call = event(10, {CompletionRequested:{llm_call_ordinal:4, model:'lab/answer', serving_provider:'Serving'}}, false);
  const answer = event(20, {MessageAppended:{message:{role:'Assistant', parts:[{Text:{text:'Full live answer'}}]}}});
  const preview = event(20, {MessageAppended:{message:{role:'Assistant', parts:[{Text:{text:'Clipped'}}]}}}, true);
  const old = event(3, {TurnStarted:{turn_id:'a'}}, false);
  const recent = mergeChatEvents([call], [preview], [answer]);
  assert.deepEqual(recent, [call, answer]);
  const withHistory = mergeChatEvents([call], [old, preview], recent);
  assert.deepEqual(withHistory, [old, call, answer]);
  const reply = conversation(withHistory).find(block => block.type === 'message');
  assert.equal(reply.model, 'lab/answer · Serving');
  assert.equal(reply.text, 'Full live answer');
});

test('a bounded pending reply resumes with the selected call model and its omission boundary', () => {
  const partial = snapshotPartial({
    event:event(100, {CompletionChunk:{llm_call_ordinal:9, deltas:[]}}, false),
    llm_call_ordinal:9, text:'prefix', reasoning:'reason', summary:'', truncated:true
  }, {turn:'a', ordinal:9, model:'lab/pending'});
  const delta = event(120, {CompletionChunk:{llm_call_ordinal:9, deltas:[
    {AppendText:{text:'after'}}, {AppendReasoning:{text:'next', summary:true}}
  ]}});
  const resumed = appendChunk(partial, delta, 'lab/pending');
  assert.equal(resumed.event.event_id, 'event-100');
  assert.equal(resumed.model, 'lab/pending');
  assert.equal(resumed.text.slice(0, resumed.omittedAfter.text), 'prefix');
  assert.equal(resumed.text.slice(resumed.omittedAfter.text), 'after');
  assert.equal(resumed.summary.slice(resumed.omittedAfter.summary), 'next');
});

test('search advances past empty batches and only the chosen older result opens a chat window', async () => {
  const calls = [];
  const hit = {event_id:'event-18', seq_id:18, snippet:'Matching shell output'};
  const chat = sessionChat({async json(path) {
    calls.push(path);
    if (path.endsWith('needle')) return {results:[], older:90};
    if (path.endsWith('before=90')) return {results:[], older:30};
    if (path.endsWith('before=30')) return {results:[hit], older:18};
    return {};
  }}, 'chat');
  const result = await chat.search('needle', null);
  assert.deepEqual(result, {results:[hit], older:18});
  await chat.window(hit.seq_id);
  assert.deepEqual(calls, [
    '/sessions/chat/chat/search?q=needle', '/sessions/chat/chat/search?q=needle&before=90',
    '/sessions/chat/chat/search?q=needle&before=30', '/sessions/chat/chat/window?through=18'
  ]);
});

test('closing, clearing or replacing a search restores the live chat and cancels the old jump', async t => {
  const elements = new Map();
  function node() {
    return {dataset:{}, contains:() => false, replaceChildren() {}, append() {},
      setAttribute() {}, addEventListener() {}};
  }
  const previousDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
  globalThis.document = {
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, node());
      return elements.get(id);
    },
    createElement:node
  };
  t.after(() => {
    if (previousDocument) Object.defineProperty(globalThis, 'document', previousDocument);
    else delete globalThis.document;
  });
  const restored = [];
  const hit = {event_id:'event-18', seq_id:18, snippet:'Old message'};
  let searchLookup, jump;
  const view = {chat:{async search() {
    searchLookup();
    return {results:[hit], older:null};
  }}};
  const search = bindChatSearch((target, result, signal) => {
    jump = signal;
    target.searchContext = {events:[]};
    target.searchFocus = {id:result.event_id};
  }, (target, wasHistorical) => restored.push([target, wasHistorical]));

  for (const end of [() => search.reset(), () => search.start(view, ''), () => search.start(view, 'new query')]) {
    const loaded = new Promise(resolve => { searchLookup = resolve; });
    search.start(view, 'old message');
    await loaded;
    await new Promise(resolve => setImmediate(resolve));
    search.move(1);
    assert.deepEqual(view.searchFocus, {id:hit.event_id});
    assert.ok(view.searchContext);
    end();
    assert.equal(jump.aborted, true);
    assert.equal(view.searchFocus, null);
    assert.equal(view.searchContext, null);
    assert.equal(search.current, undefined);
  }
  assert.deepEqual(restored, [[view, true], [view, true], [view, true]]);
  search.reset();
});

test('the pending queue anchor offers retry after failure until its resolution arrives', () => {
  const enqueued = event(1, {SessionQueuedMessageEnqueued:{message:{participant:'Pat'}}});
  const failed = event(100, {TurnFinished:{status:'failed'}});
  const resolved = event(101, {SessionQueuedMessageResolved:{
    queue_event_id:enqueued.event_id, outcome:'Dispatched'
  }});
  const notice = conversation(mergeChatEvents([enqueued], [failed]))[0];
  assert.equal(notice.canDispatch, true);
  assert.equal(conversation([enqueued, failed, resolved])[0].canDispatch, undefined);
});

test('session evidence is fetched by stable ID, shares concurrent requests and can retry a failure', async () => {
  const calls = [];
  const original = event(18, {ToolExecutionFinished:{result:{output:'Complete output'}}});
  const live = {async json(path) {
    calls.push(path);
    if (calls.length === 1) throw new Error('Temporary failure');
    return original;
  }};
  const chat = sessionChat(live, 'one');
  await assert.rejects(chat.event(original.event_id), /Temporary failure/);
  assert.equal(await Promise.all([chat.event(original.event_id), chat.event(original.event_id)])
    .then(([first, second]) => first === second && first === original), true);
  await sessionChat(live, 'two').event(original.event_id);
  assert.deepEqual(calls, ['/sessions/one/chat/events/event-18', '/sessions/one/chat/events/event-18',
    '/sessions/two/chat/events/event-18']);
});

test('closed activity groups build no body and only materialize once when disclosed', () => {
  const details = new EventTarget();
  details.open = false;
  let built = 0;
  const restore = materializeOnOpen(details, () => { built++; });
  details.dispatchEvent(new Event('toggle'));
  assert.equal(built, 0);
  details.open = true;
  restore();
  details.dispatchEvent(new Event('toggle'));
  restore();
  assert.equal(built, 1);
});

test('marked report deliveries merge across windows and keep each original assignment', () => {
  function delivery(seq, {request, sourceBranch = 'child-branch', sourceTurn = 'report-turn', targetBranch = 'branch', direction = 'received'} = {}) {
    const record = event(seq, {RelatedSessionMessageRecorded:{direction, message:{
      kind:'result', source_session_id:'child', source_branch_id:sourceBranch,
      caused_by_turn_id:sourceTurn, text:'Identical report text'
    }}}, request === 'request-2');
    record.branch_id = targetBranch;
    if (request) record.attributes = {'belltower.report':{message_id:'source-reply', request_event_id:request}};
    return record;
  }

  const first = delivery(3, {request:'request-1'});
  const second = delivery(5, {request:'request-2'});
  const manual = delivery(4);
  const otherBranch = delivery(6, {request:'request-3', targetBranch:'other-branch'});
  const otherSource = delivery(7, {request:'request-4', sourceBranch:'other-source-branch'});
  const otherTurn = delivery(8, {request:'request-5', sourceTurn:'later-turn'});
  const sent = delivery(9, {request:'request-6', direction:'sent'});
  const recent = [manual, second, otherBranch, otherSource, otherTurn, sent];

  assert.equal(conversation(recent)[1].deliveries.length, 1);
  const blocks = conversation(mergeChatEvents([first], recent));
  assert.deepEqual(blocks.map(block => block.event.event_id),
    ['event-3', 'event-4', 'event-6', 'event-7', 'event-8']);
  assert.deepEqual(blocks[0].deliveries, [
    {event:first, requestEventId:'request-1'},
    {event:second, requestEventId:'request-2'}
  ]);
  assert.equal(blocks[1].deliveries, undefined);
});
