import assert from 'node:assert/strict';
import test from 'node:test';
import {retentionPresentation} from '../src/workspace/model-picker.mjs';

const evidence = {
  source_url:'https://openrouter.ai/api/v1/endpoints/zdr',
  checked_at:'2026-12-07T12:30:00Z'
};

test('shows published route retention labels with their native evidence', () => {
  for (const [kind, label] of [
    ['zero_retention', 'ZDR'], ['safety_retention', 'Safety retention'],
    ['retention_and_training', 'Retention and training'], ['unknown', 'Unknown']
  ]) {
    const result = retentionPresentation({...evidence, kind});
    assert.equal(result.label, label);
    assert.equal(result.source, evidence.source_url);
    assert.equal(result.checked, evidence.checked_at);
    assert.deepEqual(result.selection, {...evidence, kind});
    assert.doesNotMatch(result.note, /days/);
  }
});

test('missing or unsafe route evidence cannot present a verified retention tier', () => {
  for (const policy of [
    undefined,
    {kind:'zero_retention'},
    {...evidence, kind:'future_tier'},
    {...evidence, kind:'safety_retention', checked_at:'recently'},
    {...evidence, kind:'zero_retention', source_url:'javascript:alert(1)'},
    {...evidence, kind:'zero_retention', source_url:'https://user:password@openrouter.ai/policy'}
  ]) {
    const result = retentionPresentation(policy);
    assert.equal(result.label, 'Unknown');
    assert.equal(result.source, undefined);
    assert.deepEqual(result.selection, {kind:'unknown'});
  }
});
