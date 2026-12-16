import assert from 'node:assert/strict';
import test from 'node:test';
import {messageNotices} from '../src/workspace/notifications.mjs';
import {workspaceStorageScope} from '../src/workspace/live.mjs';

function browserStorage() {
  const values = new Map();
  return {getItem:key => values.get(key), setItem:(key, value) => values.set(key, value)};
}

test('copies of a workspace on two hosts keep separate read positions after reconnect', () => {
  const storage = browserStorage();
  const space = 'shared-workspace', account = 'same-orcid';
  assert.equal(workspaceStorageScope(space, '/workspace'), space);
  const open = host => messageNotices(
    workspaceStorageScope(space, '/connect/' + host + '/workspace') + '.' + account + '.notices.',
    storage, () => {});
  const first = open('first-host'), second = open('second-host');
  const empty = {incoming:{}}, message = {incoming:{chat:7}, direct_incoming:{peer:12}};
  for (const host of [first, second]) { host.update(empty); host.update(message); }
  first.read('chat/chat', 7);
  first.read('dm/peer', 12);
  for (const [host, unread] of [['first-host', false], ['second-host', true]]) {
    const reopened = open(host);
    reopened.update(message);
    assert.equal(reopened.isUnread('chat/chat'), unread);
    assert.equal(reopened.isUnread('dm/peer'), unread);
  }
});

test('direct read positions follow the person across folders but stay on the authenticated host', () => {
  const storage = browserStorage();
  const open = (folder, host) => messageNotices(folder+'/', storage, () => {}, host+'/user/');
  const first = open('A','atlas'), second = open('B','atlas'), elsewhere = open('C','evolution');
  const sent = {direct_incoming:{peer:6}};
  for (const view of [first,second,elsewhere]) {
    view.update({incoming:{},direct_incoming:{}});
    view.update({incoming:{task:4},...sent});
    view.update(sent);
    assert.ok(view.isUnread('chat/task'));
  }
  first.read('dm/peer', 6);
  second.refresh(); elsewhere.refresh();
  assert.equal(second.isUnread('dm/peer'),false);
  assert.ok(elsewhere.isUnread('dm/peer'));
});

test('existing history is quiet, later chat and DM heads mark only their conversations', () => {
  const paints = [], storage = browserStorage();
  const tab = messageNotices('space/A/', storage, (unread, notice) => paints.push([[...unread], notice]));
  const history = {incoming:{first:15}, direct_incoming:{B:18}};
  tab.update(history);
  assert.deepEqual(paints.at(-1), [[], null]);
  const latest = {incoming:{first:22, another:24}, direct_incoming:{B:25}};
  tab.update(latest, {key:'chat/first', through:22});
  assert.deepEqual(paints.at(-1), [['chat/another','dm/B'], 'dm/B']);
  const times = paints.length;
  tab.update(latest);
  assert.equal(paints.length, times);
  tab.dismiss();
  assert.deepEqual(paints.at(-1), [['chat/another','dm/B'], null]);
  tab.read('dm/B', 24);
  assert.ok(tab.isUnread('dm/B'));
  tab.read('dm/B', 25);
  assert.equal(tab.isUnread('dm/B'), false);
  tab.update({incoming:{first:22}, direct_incoming:{}});
  assert.deepEqual(paints.at(-1), [[], null]);
});

test('read positions survive reload, sync across tabs and stay scoped to their account', () => {
  const storage = browserStorage(), blank = {incoming:{}}, posted = {incoming:{topic:55}};
  const make = prefix => messageNotices(prefix, storage, () => {});
  const a = make('space/A/');
  a.update(blank); a.update(posted);
  const b = make('space/A/'); b.update(posted);
  assert.ok(b.isUnread('chat/topic'));
  const other = make('space/B/'); other.update(posted);
  assert.equal(other.isUnread('chat/topic'), false);
  a.read('chat/topic',55); b.refresh();
  assert.equal(b.isUnread('chat/topic'), false);
  const later = {incoming:{topic:56}};
  b.update(later); a.update(later);
  assert.ok(a.isUnread('chat/topic'));
});

test('without browser storage the current tab still tracks messages', () => {
  const denied = {getItem() {throw new Error('private');}, setItem() {throw new Error('private');}};
  const tab = messageNotices('local/', denied, () => {});
  tab.update({sessions:[]}); // An older server can still list chats.
  tab.update({incoming:{main:1}});
  tab.update({incoming:{main:2}});
  assert.ok(tab.isUnread('chat/main'));
  tab.read('chat/main',2);
  assert.equal(tab.isUnread('chat/main'), false);
});
