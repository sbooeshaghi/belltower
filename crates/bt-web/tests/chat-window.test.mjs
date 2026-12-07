import assert from 'node:assert/strict';
import test from 'node:test';
import {materializeOnOpen, mergeChatEvents, sessionChat, snapshotPartial} from '../src/workspace/chat-window.mjs';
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
