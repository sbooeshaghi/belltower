import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {runInNewContext} from 'node:vm';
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
  assert.deepEqual(paints.at(-1), [['chat/another','dm/B'], {key:'dm/B', seq:25, source:'human'}]);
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

test('a quick first reply after a directory-only listing is distinct from old chats', () => {
  const alerts = [];
  const tab = messageNotices('host/', browserStorage(), (_, notice) => { if (notice) alerts.push(notice); }, 'dm/');
  tab.update({direct_incoming:{}});
  tab.created('new');
  const heads = {new:3, old:22};
  tab.update({incoming:heads, agent_replies:heads});
  tab.update({incoming:heads, agent_replies:heads});
  assert.deepEqual(alerts, [{key:'chat/new', seq:3, source:'agent'}]);
  assert.equal(tab.isUnread('chat/old'), false);
});

test('a larger sequence in a different journal cannot mask a completion', () => {
  const alerts = [];
  const tab = messageNotices('scope/', browserStorage(), (unread, notice) => {
    if (notice) alerts.push([unread.size, notice]);
  });
  tab.update({incoming:{}, direct_incoming:{}});
  const list = {incoming:{peer:500, task:2, other:3}, agent_replies:{task:2, other:3}, direct_incoming:{B:800}};
  tab.update(list);
  tab.update(list);
  assert.deepEqual(alerts, [[4, {key:'chat/task', seq:2, source:'agent'}]]);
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

test('only a new matching completion announces the agent, even after directory updates or replay', () => {
  const notices = [];
  const tab = messageNotices('local/', browserStorage(), (_, notice) => notices.push(notice));
  tab.update({direct_incoming:{}});
  const reply = seq => ({incoming:{task:seq}, agent_replies:{task:seq}});
  tab.update(reply(4));
  assert.equal(notices.at(-1), null);
  tab.update({incoming:{other:5, task:6}, agent_replies:{task:6}});
  const latest = notices.at(-1);
  assert.deepEqual(latest, {key:'chat/task', seq:6, source:'agent'});
  tab.read('chat/other', 5);
  assert.equal(notices.at(-1), latest);
  tab.update({incoming:{}});
  tab.update(reply(4));
  tab.update(reply(6));
  assert.equal(notices.at(-1), null);
  tab.update({incoming:{task:7}, agent_replies:{task:6}});
  assert.deepEqual(notices.at(-1), {key:'chat/task', seq:7, source:'human'});
  tab.dismiss();
  tab.update(reply(8));
  assert.deepEqual(notices.at(-1), {key:'chat/task', seq:8, source:'agent'});
});

test('Mac bridge sends only opaque targets, distinguishing replies and humans even while working', () => {
  const code = readFileSync(new URL('../../../deploy/desktop/macos/message-notifications.js', import.meta.url), 'utf8');
  const sent = [], notice = {dataset:{}, hidden:false};
  let mutate, clicks = 0, next = 0;
  const open = {click() { clicks++; }};
  const window = {webkit:{messageHandlers:{messageNotification:{postMessage:value => sent.push(value)}}}};
  runInNewContext(code, {
    window, crypto:{randomUUID:() => 'id-' + ++next},
    document:{
      getElementById:id => id === 'message-notice' ? notice : open,
      querySelector:() => ({}),
      querySelectorAll:() => [{matches:() => true, closest:() => ({dataset:{humanCount:'1'}})}]
    },
    MutationObserver:class {
      constructor(callback) { mutate = callback; }
      observe(element) { assert.equal(element, open); }
    }
  });
  mutate();
  assert.deepEqual(sent, []);
  notice.dataset.source = 'agent';
  mutate();
  window.openMessageNotification('id-1');
  notice.dataset.source = 'human';
  mutate();
  window.openMessageNotification('id-1');
  window.openMessageNotification('id-2');
  notice.hidden = true;
  mutate();
  window.openMessageNotification('id-2');
  assert.deepEqual(sent, ['agent:id-1', 'id-2', '']);
  assert.equal(clicks, 2);
});
