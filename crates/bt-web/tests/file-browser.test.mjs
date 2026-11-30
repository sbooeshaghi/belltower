import assert from 'node:assert/strict';
import test from 'node:test';
import {workspacePath} from '../src/workspace/file-browser.mjs';

test('the address bar resolves workspace files, folders and parent segments', () => {
  assert.equal(workspacePath('/plots//./current/Figure 1.svg'),'plots/current/Figure 1.svg');
  assert.equal(workspacePath('/plots/old/../'),'plots/');
  assert.equal(workspacePath('/plots/../'),'');
  assert.equal(workspacePath('/plots/.'),'plots/');
  for (const path of ['../outside', '/plots/../../secret','https://example.com','a\\b']) {
    assert.throws(() => workspacePath(path));
  }
});
