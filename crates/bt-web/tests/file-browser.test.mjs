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

test('host location resolves edits relative to the open file and stays inside the chat folder', () => {
  const root = '/workspace/Data check/';
  const open = value => browserDestination(value,[root+'Notes/',root+'readings.csv'],root,'Notes/Protocol.txt');
  assert.deepEqual(open('/workspace/Data check/Notes/Protocol.txt'),{kind:'files',path:'Notes/Protocol.txt'});
  assert.deepEqual(open('/workspace/Data check'),{kind:'files',path:''});
  assert.deepEqual(open('/workspace/Data check/Notes'),{kind:'files',path:'Notes/'});
  assert.deepEqual(open('./'),{kind:'files',path:'Notes/'});
  assert.deepEqual(open('Δ sample.txt'),{kind:'files',path:'Notes/Δ sample.txt'});
  assert.deepEqual(open('readings.csv'),{kind:'files',path:'Notes/readings.csv'});
  assert.deepEqual(open('../readings.csv'),{kind:'files',path:'readings.csv'});
  for (const path of ['../../other','/workspace/Data check/../other','/workspace/Data check 2/','/etc']) {
    assert.throws(() => open(path));
  }
});

test('address input respects the visible root and keeps requests session-relative', () => {
  assert.deepEqual(browserDestination('/Notes/Protocol.txt',[],'/','other/'),{kind:'files',path:'Notes/Protocol.txt'});
  assert.deepEqual(browserDestination('C:\\Studies\\蛋白\\data.csv',[],'C:/Studies/'),{kind:'files',path:'蛋白/data.csv'});
  assert.throws(() => browserDestination('D:\\Studies\\data.csv',[],'C:/Studies/'));
  assert.deepEqual(browserDestination('Notes',['/other/Notes/','/project/Notes/'],'/project/'),{kind:'files',path:'Notes/'});
});
