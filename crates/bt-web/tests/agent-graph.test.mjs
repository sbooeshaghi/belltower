import assert from 'node:assert/strict';
import test from 'node:test';
import {canClose, captureLabel, eventLabel, openParent, workflowLabel} from '../src/workspace/agent-graph.mjs';

test('an idle child needs a recorded terminal outcome before its tab can close', () => {
  const state = (runtime_state, latest_turn_status) => workflowLabel({session:{status:'Active'},runtime_state,latest_turn_status});
  assert.equal(canClose(state('Idle')),false);
  assert.equal(canClose(state('Idle','later_protocol_value')),false);
  for (const status of ['completed','failed','cancelled']) {
    assert.equal(canClose(state('Idle',status)),true);
    assert.equal(eventLabel({payload:{TurnFinished:{status}}}),state('Idle',status));
  }
  for (const runtime of ['Working','CancelRequested','WaitingOnInput','WaitingOnApproval'])
    assert.equal(canClose(state(runtime,'completed')),false);
  assert.equal(state('WaitingOnApproval','completed'),'Needs approval');
});

test('an offline status is limited to the evidence in that capture', () => {
  const awaiting = {events:[{entry:{title:'turn.finished',line:10,status:'awaiting_approval'}}],
    lifecycle:{state:'open',line:10}};
  assert.equal(captureLabel(awaiting),'Needs approval');
  const finished = {events:[],lifecycle:{state:'terminal_observed',signal:'completed'}};
  assert.equal(canClose(captureLabel(finished)),true);
  assert.equal(canClose(captureLabel({...finished,health:{incomplete_tail:true}})),false);
  assert.equal(canClose(captureLabel({events:[],lifecycle:{state:'unknown'}})),false);
});

test('closing a selected nested tab returns to the nearest open ancestor by ID', () => {
  const root = 'main', nodes = new Map([[root,{}],['a',{parent:root}],['b',{parent:'a'}],['c',{parent:'b'}]]);
  assert.equal(openParent(nodes.get('c'),nodes,new Set(),root),'b');
  assert.equal(openParent(nodes.get('c'),nodes,new Set(['b']),root),'a');
  assert.equal(openParent(nodes.get('c'),nodes,new Set(['a','b']),root),root);
  assert.equal(openParent({parent:'unavailable'},nodes,new Set(),root),root);
});
