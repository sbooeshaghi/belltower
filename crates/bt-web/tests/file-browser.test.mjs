import assert from 'node:assert/strict';
import test from 'node:test';
import {workspacePath, browserDestination} from '../src/workspace/file-browser.mjs';

test('the address bar resolves workspace files, folders and parent segments', () => {
  assert.equal(workspacePath('/plots//./current/Figure 1.svg'),'plots/current/Figure 1.svg');
  assert.equal(workspacePath('/plots/old/../'),'plots/');
  assert.equal(workspacePath('/plots/../'),'');
  assert.equal(workspacePath('/plots/.'),'plots/');
  for (const path of ['../outside', '/plots/../../secret','https://example.com','a\\b']) {
    assert.throws(() => workspacePath(path));
  }
});

test('launcher resolves matching workspace files and rejects URLs', () => {
  const files = ['/plate.csv','/plots/','/plot.svg'];
  assert.deepEqual(browserDestination('plate',files),{kind:'files',path:'plate.csv'});
  assert.deepEqual(browserDestination('/plots',files),{kind:'files',path:'plots/'});
  assert.deepEqual(browserDestination('plot',files),{kind:'matches',query:'plot',paths:['/plots/','/plot.svg']});
  for (const value of ['https://example.org','javascript:alert(1)','data:text/html,hello','https://name:secret@example.org','file:///tmp/file']) {
    assert.throws(() => browserDestination(value));
  }
});
