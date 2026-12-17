import assert from 'node:assert/strict';
import test from 'node:test';
import {applyQueueWindow, bindChatSearch, materializeOnOpen, mergeChatEvents, queueNeedsRefresh, queueRetryButton, refreshQueueAnchor, sessionChat, snapshotPartial} from '../src/workspace/chat-window.mjs';
import {appendChunk, conversation, updateToolRequests} from '../src/workspace/thread.mjs';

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

test('pending messages show the original text and attachments until dispatch, then render only once', () => {
  const message = {role:'User', participant:'Pat', parts:[
    {Text:{text:'Check this figure\nagainst the data.'}}, {Image:{image:{hash:'plot'}}}
  ]};
  const pending = event(7, {SessionQueuedMessageEnqueued:{message}});
  const [bubble] = conversation([pending]);
  assert.equal(bubble.type, 'message');
  assert.equal(bubble.queued, 'Queued');
  assert.equal(bubble.text, message.parts[0].Text.text);
  assert.equal(bubble.author, 'Pat');
  assert.deepEqual(bubble.images, [{hash:'plot'}]);
  const resolved = event(8, {SessionQueuedMessageResolved:{queue_event_id:pending.event_id, outcome:'Dispatched'}});
  const history = conversation([pending, resolved, event(9, {MessageAppended:{message}})]);
  assert.deepEqual(history.filter(b => b.type === 'message').map(b => b.text), [bubble.text]);
  assert.ok(!history.some(b => b.queued));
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

function mockButtonDocument(t) {
  const previousDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
  globalThis.document = {createElement:() => new EventTarget()};
  t.after(() => {
    if (previousDocument) Object.defineProperty(globalThis, 'document', previousDocument);
    else delete globalThis.document;
  });
}

test('hosted model-only chats allow queue dispatch for the owner and hide it from text-only guests', t => {
  mockButtonDocument(t);
  const queued = event(2, {SessionQueuedMessageEnqueued:{message:{participant:'Pat'}}});
  const finished = event(3, {TurnFinished:{status:'cancelled', finish_reason:'BudgetExhausted'}});
  const view = {events:[queued, finished], cursor:3, eventIds:new Set([queued.event_id])};
  applyQueueWindow(view, {...view, context:[], pending_queue_event_id:queued.event_id});
  const [block] = conversation(view.events, undefined, undefined, view.queueHead);
  const calls = [];
  const live = {async json(path, body) { calls.push([path, body]); }};
  const mode = {model_only:true, hosted:{text_only:true}};
  assert.equal(queueRetryButton(block, {live, mode}, view, assert.fail), null);
  mode.hosted.text_only = false;
  assert.equal(queueRetryButton(block, {live:null, mode}, view, assert.fail), null);
  const send = queueRetryButton(block, {live, mode}, view, assert.fail);
  assert.deepEqual(calls, []);
  send.dispatchEvent(new Event('click'));
  assert.deepEqual(calls, [['/sessions/chat/queue/event-2/dispatch', {}]]);
});

test('renewing a limit allows one explicit dispatch of the idle FIFO head, including after reopen', async t => {
  mockButtonDocument(t);
  const start = event(1, {TurnStarted:{}});
  const queued = event(2, {SessionQueuedMessageEnqueued:{message:{participant:'Pat'}}});
  const finished = event(3, {TurnFinished:{status:'completed'}});
  const view = {events:[start, queued, finished], cursor:3, eventIds:new Set([queued.event_id])};
  const window = {context:[queued], events:[finished], cursor:3, pending_queue_event_id:queued.event_id};
  assert.equal(queueNeedsRefresh(view, start), false);
  assert.equal(queueNeedsRefresh(view, queued), false);
  assert.equal(queueNeedsRefresh(view, finished), true);
  applyQueueWindow(view, window);
  const attempts = [], errors = [];
  let limited = true;
  const live = {async json(path) {
    attempts.push(path);
    if (limited) throw new Error('Budget exhausted');
  }};
  const send = () => queueRetryButton(conversation(view.events, undefined, undefined, view.queueHead)[1],
    {live, mode:{}}, view, message => errors.push(message));
  const button = send();
  button.dispatchEvent(new Event('click'));
  await Promise.resolve();
  assert.deepEqual(errors, ['Budget exhausted']);
  assert.equal(button.disabled, false);
  limited = false;
  assert.equal(attempts.length, 1);
  button.dispatchEvent(new Event('click'));
  send().dispatchEvent(new Event('click'));
  await Promise.resolve();
  button.dispatchEvent(new Event('click'));
  assert.deepEqual(attempts, Array(2).fill('/sessions/chat/queue/event-2/dispatch'));
  assert.equal(queueNeedsRefresh(view, event(4, {SessionQueuedMessageResolved:{queue_event_id:queued.event_id, outcome:'Dispatched'}})), false);
  queueNeedsRefresh(view, event(5, {TurnStarted:{}}));
  assert.equal(applyQueueWindow(view, window), false);
  assert.equal(send(), null);
  button.dispatchEvent(new Event('click'));
  assert.equal(attempts.length, 2);

  for (const [terminal, allowed] of [
    [{status:'completed'}, true],
    [{status:'cancelled', finish_reason:'BudgetExhausted'}, true],
    [{status:'cancelled', finish_reason:'Cancelled'}, false],
    [{status:'awaiting_approval'}, false],
    [{status:'awaiting_input'}, false]
  ]) {
    const reopened = {events:[queued], eventIds:new Set([queued.event_id]), cursor:3};
    applyQueueWindow(reopened, {...window, events:[event(3, {TurnFinished:terminal})]});
    assert.equal(reopened.queueHead, allowed ? queued.event_id : null);
  }
  assert.equal(attempts.length, 2, 'opening a chat must not send anything');
});

test('a second failure restores the next out-of-window FIFO head without changing navigation or replay', async t => {
  mockButtonDocument(t);
  const queued = seq => event(seq, {SessionQueuedMessageEnqueued:{message:{participant:'Pat'}}}, false);
  const first = queued(1), next = queued(2);
  const fail = seq => event(seq, {TurnFinished:{status:'failed'}});
  const dispatches = [];
  const live = {async json(path, body) { dispatches.push([path, body]); }};
  const retry = view => queueRetryButton(
    conversation(view.events, undefined, undefined, view.queueHead ?? null).find(block => block.canDispatch) || {},
    {live, mode:{}}, view, assert.fail);
  const imported = queued(0);
  const events = [imported, first, fail(100)];
  const view = {events, eventIds:new Set(events.map(e => e.event_id)), older:52, cursor:100};
  const initial = {events:[imported, fail(100)], context:[first], cursor:100, pending_queue_event_id:first.event_id};
  applyQueueWindow(view, initial);
  retry(view).dispatchEvent(new Event('click'));
  events.push(event(101, {SessionQueuedMessageResolved:{queue_event_id:first.event_id, outcome:'Dispatched'}}),
    event(102, {TurnStarted:{turn_id:'retry'}}), fail(103));
  const history = {events:[queued(4)], older:3};
  Object.assign(view, {eventIds:new Set(events.map(e => e.event_id)), cursor:103, searchContext:history});
  let finish;
  view.chat = {window(through) {
    assert.equal(through, null);
    return new Promise(resolve => {finish = resolve;});
  }};
  assert.equal(retry(view), null);
  const updating = refreshQueueAnchor(view);
  const later = event(104, {MessageAppended:{message:{role:'User', parts:[{Text:{text:'A live arrival'}}]}}});
  view.events.push(later);
  view.eventIds.add(later.event_id);
  view.cursor = 104;
  const page = {events:[fail(103)], context:[next], cursor:103, older:57, pending_queue_event_id:next.event_id};
  finish(page);
  assert.equal(await updating, true);
  assert.equal(view.cursor, 104);
  assert.equal(view.older, 52);
  assert.equal(view.searchContext, history);
  assert.deepEqual(view.events.map(e => e.seq_id), [0,1,2,100,101,102,103,104]);
  assert.equal(retry(view), null);
  view.searchContext = null;
  retry(view).dispatchEvent(new Event('click'));
  assert.deepEqual(dispatches, [['/sessions/chat/queue/event-1/dispatch', {}], ['/sessions/chat/queue/event-2/dispatch', {}]]);
  const again = refreshQueueAnchor(view);
  finish(page);
  assert.equal(await again, false);
  assert.equal(applyQueueWindow(view, initial), false, 'a delayed older snapshot cannot restore A');
  assert.equal(view.queueHead, next.event_id);
  const inProgress = event(105, {TurnStarted:{turn_id:'new'}});
  applyQueueWindow(view, {...page, events:[fail(103), inProgress], cursor:105});
  assert.equal(retry(view), null, 'an ahead-of-stream snapshot already shows an active turn');
  const legacy = {...initial, cursor:106};
  delete legacy.pending_queue_event_id;
  applyQueueWindow(view, legacy);
  assert.equal(retry(view), null, 'old and imported enqueues cannot grant themselves dispatch authority');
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

test('a resumed result names the original request despite a reused provider ID', () => {
  const call = {call_id:'duplicate', tool_name:'shell'};
  const first = event(1, {ToolCallRequested:call});
  const second = {...event(2, {ToolCallRequested:call}), branch_id:'second'};
  const finished = {...event(3, {ToolExecutionFinished:{...call,result:{output:'alpha'}}}),
    turn_id:'resume', attributes:{'tool.request_event_id':first.event_id}};
  const rows = conversation([first, second, finished]).flatMap(b => b.items || []);
  assert.equal(rows.length, 2);
  assert.equal(rows[0].result, finished);
  assert.equal(rows[1].result, undefined);
});

test('a skipped or resumed sibling cannot dismiss another pending approval', () => {
  const view = {tools:new Map(), approvals:new Map()};
  const call = {call_id:'shared', tool_name:'shell'};
  const first = event(1, {ToolCallRequested:call});
  const second = {...event(2, {ToolCallRequested:call}), branch_id:'fork'};
  const ask = {...event(3, {ToolApprovalRequested:call}), branch_id:'fork',
    attributes:{'tool.request_event_id':second.event_id}};
  const skipped = {...event(4, {ToolExecutionFinished:call}), attributes:{'tool.not_started':true}};
  const done = {...event(5, {ToolExecutionFinished:call}), turn_id:'resume',
    attributes:{'tool.request_event_id':first.event_id}};
  for (const e of [first,second,ask,skipped,done]) updateToolRequests(view, e);
  assert.deepEqual([...view.tools.values()], [second]);
  assert.deepEqual([...view.approvals.values()], [ask]);
  updateToolRequests(view, {...ask, payload:{ToolApprovalResolved:call}});
  assert.equal(view.approvals.size, 0);
  const rows = conversation([first,skipped,done]).flatMap(block => block.items || []);
  assert.equal(rows[0].result, done);
  assert.equal(rows[1].type, 'result');
});

test('an unlinked result on a fork never claims the parent branch request', () => {
  const call = {call_id:'reused', tool_name:'shell'};
  const request = event(1, {ToolCallRequested:call});
  const orphan = {...event(2, {ToolExecutionFinished:call}), branch_id:'fork'};
  const result = event(3, {ToolExecutionFinished:call});
  const rows = conversation([request, orphan, result]).flatMap(block => block.items || []);
  assert.equal(rows[0].result, result);
  assert.equal(rows[1].event, orphan);
});

test('a provider refusal remains visible after reload without displaying internal reasons', () => {
  const reply = parts => conversation([event(1, {MessageAppended:{message:{role:'Assistant', parts}}})])
    .filter(block => block.type === 'message').map(block => block.text);
  const refusal = {Refusal:{text:null, provider_reason:'internal'}};
  assert.deepEqual(reply([refusal]), ['The model declined the request.']);
  assert.deepEqual(reply([{Refusal:{text:'Unavailable.'}}]), ['Unavailable.']);
  assert.deepEqual(reply([{Text:{text:'Explanation'}},refusal]), ['Explanation']);
  const reason = {Refusal:{text:'Unavailable.'}};
  assert.deepEqual(reply([{Text:{text:' '}}, reason]), ['Unavailable.']);
  assert.deepEqual(reply([reason, {Text:{text:'Try again later.'}}]), ['Unavailable.\n\nTry again later.']);
  assert.deepEqual(reply([{Reasoning:{text:'Analysis'}}]), []);
});
