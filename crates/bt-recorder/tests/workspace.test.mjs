import test from 'node:test';
import assert from 'node:assert/strict';
import {activitySummary, conversation, reportExcerpt, timestamp, toolLabel} from '../../bt-web/src/workspace/thread.mjs';

const event = (kind, payload) => ({payload:{[kind]:payload}});
const request = call_id => event('ToolCallRequested', {call_id, tool_name:'shell', arguments:{command:'python3 assay.py plate.csv'}});
const result = call_id => event('ToolExecutionFinished', {call_id, tool_name:'shell', result:{is_error:false, output:{status:0}}});

test('policy approvals keep adjacent tool calls together and preserve their evidence', () => {
  const approval = event('ToolApprovalResolved', {
    call_id:'a', tool_name:'shell', decision:{Approved:{source:{kind:'policy'}}}
  });
  const recorded = result('a');
  const blocks = conversation([request('a'), approval, recorded, request('b'), result('b')]);
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].items.length, 2);
  assert.equal(blocks[0].items[0].policyApproval, approval);
  assert.equal(blocks[0].items[0].result, recorded);
  assert.equal(toolLabel(blocks[0].items[0].data), 'python3 assay.py plate.csv');
});

test('a child report points to the turn that produced it', () => {
  const report = event('RelatedSessionMessageRecorded', {direction:'received', message:{
    kind:'result', source_session_id:'reviewer', caused_by_turn_id:'review-turn', text:'Difference 5'
  }});
  const [block] = conversation([report]);
  assert.equal(block.event, report);
  assert.equal(block.session, 'reviewer');
  assert.equal(block.turn, 'review-turn');
});

test('a duplicate pending call does not absorb the recorded result', () => {
  const [{items}] = conversation([request('a'), request('a'), result('a')]);
  assert.deepEqual(items.map(item => item.type), ['tool','tool','result']);
});

test('canonical timestamps preserve ordinal days and offsets', () => {
  assert.equal(timestamp([2026,328,15,2,29,167000000,-8,0,0]).toISOString(), '2026-11-24T23:02:29.167Z');
});

test('collapsed activity describes completed work and distinguishes failures and missing results', () => {
  const toolRequest = (call_id, tool_name, path) => event('ToolCallRequested', {call_id, tool_name, arguments:{path}});
  const failed = event('ToolExecutionFinished', {call_id:'bad', tool_name:'shell', result:{is_error:true}});
  const [{items}] = conversation([
    toolRequest('edit', 'edit', 'assay.py'), result('edit'),
    toolRequest('write', 'write', 'assay.py'), result('write'),
    toolRequest('read', 'read', 'plate.csv'), result('read'),
    request('run'), result('run'), request('bad'), failed, request('pending')
  ]);
  assert.deepEqual(activitySummary(items), {
    label:'Updated assay.py · Read plate.csv · Ran python3 assay.py plate.csv',
    failed:1, missing:1
  });
});

test('inline reviewer findings are excerpted from the report without rewriting it', () => {
  const report = 'Plate reader data:\n- Blank wells 1 and 3\n\nComputed results:\n- Treatment minus control: **5.0**';
  assert.equal(reportExcerpt(report), '- Treatment minus control: **5.0**');
  assert.equal(reportExcerpt('Difference 5'), 'Difference 5');
});

test('a failed model call retains its provider stop and proposed tool without implying execution', () => {
  const chunk = event('CompletionChunk', {llm_call_ordinal:3, deltas:[
    {OpenToolCall:{tool_name:'read', call_id:'r'}}, {AppendToolCallArguments:{call_id:'r', partial_json:'{"path":"plate.csv"}'}}, {Finished:{provider_reason:'tool_calls'}}
  ]});
  const done = event('CompletionFinished', {llm_call_ordinal:3, finish_reason:'Error'});
  const blocks = conversation([chunk, done]);
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].type, 'failure');
  assert.match(blocks[0].text, /provider stopped with tool_calls · proposed Read plate\.csv/);
});

test('only the pending queue head offers recovery and delivery resolves its original notice', () => {
  const queue = name => ({...event('SessionQueuedMessageEnqueued', {message:{participant:name}}), event_id:name});
  const failed = event('TurnFinished', {status:'failed'});
  const events = [queue('Ada'), queue('Lin'), failed];
  assert.equal(conversation(events).filter(block => block.canDispatch).length, 1);
  const resolved = event('SessionQueuedMessageResolved', {queue_event_id:'Ada', outcome:'Dispatched'});
  const [ada, lin] = conversation([...events, resolved]);
  assert.equal(ada.resolution, resolved);
  assert.match(ada.text, /dispatched/);
  assert.equal(lin.canDispatch, true);
});

test('Qwen report preview includes the recorded result after the working', () => {
  const lines = '- Blank mean: 2.0\n- Corrected control mean: 6.0\n- Corrected treatment mean: 11.0\n- Treatment - Control = 5.0';
  const report = 'Working. '.repeat(65) + '\n**REPORT: Shared Plate Assay Arithmetic Verification**\n' + lines;
  assert.ok(reportExcerpt(report).endsWith(lines));
  assert.ok(reportExcerpt(report).length < 420);
  const inline = "**Conclusion:** The difference is 5.\nFurther details follow.";
  assert.equal(reportExcerpt(inline), inline);
});

test('successive replies identify the serving provider reported for each call', () => {
  const events = ['Morph','Amazon Bedrock',undefined].flatMap((serving_provider, i) => {
    const turn_id = 'turn-' + i;
    return [
      {turn_id, ...event('CompletionFinished', {llm_call_ordinal:1, model:'amazon/ergo-1.0', serving_provider})},
      {turn_id, ...event('MessageAppended', {message:{role:'Assistant', parts:[{Text:{text:'33'}}]}})}
    ];
  });
  assert.deepEqual(conversation(events).filter(b => b.type === 'message').map(b => b.model),
    ['amazon/ergo-1.0 · Morph', 'amazon/ergo-1.0 · Amazon Bedrock', 'amazon/ergo-1.0']);
});
