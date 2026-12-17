import assert from 'node:assert/strict';
import test from 'node:test';
import {chatReturnPath, openInvitation, prepareWorkspaceLink} from './invitation.mjs';
import {workspaceLink} from './home.mjs';

const space = '2c666e68-d388-4439-b315-bf2065db040f';
const invite = ['a'.repeat(43), space];
const route = 'https://router.example.org/connect/' + 'b'.repeat(64) + '/workspace';
const keys = {inviteKey:'invitation', returnKey:'return'};

test('ORCID returns to the selected draft, chat or DM on the same host', () => {
  const search = '?space='+space;
  assert.equal(chatReturnPath(search,'#new-chat'), search+'#new-chat');
  assert.equal(chatReturnPath(search+'&task='+space,''), search+'&task='+space);
  assert.equal(chatReturnPath(search,'#dm/lab%2Fpeer'),search+'#dm/lab%2Fpeer');
  assert.equal(chatReturnPath(search+'&redirect=elsewhere','#invite=private'),search);
  assert.equal(chatReturnPath('?space=elsewhere','#dm/%'), '');
});

function tab(suffix, desktop = false) {
  const values = new Map();
  const location = new URL(route + suffix);
  return Object.assign(new EventTarget(), {
    location,
    history:{replaceState:(_state, _title, path) => { location.href = new URL(path, location); }},
    navigator:{userAgent:desktop ? 'Mozilla/5.0 BelltowerDesktop/1' : 'Mozilla/5.0'},
    sessionStorage:{
      getItem:key => values.get(key) ?? null,
      setItem:(key, value) => values.set(key, value),
      removeItem:key => values.delete(key)
    }
  });
}

test('the browser offers both clients before sign-in and the desktop handles the same invitation directly', async () => {
  const fragment = '#invite=' + invite[0] + '&space=' + space;
  const source = tab('?task=previous-chat' + fragment);
  source.sessionStorage.setItem(keys.returnKey, '?task=previous-chat');
  let continueInBrowser;
  const pending = prepareWorkspaceLink(source, keys, desktopURL => {
    assert.equal(desktopURL, route.replace(/^https:/, 'belltower:') + fragment);
    return new Promise(resolve => { continueInBrowser = resolve; });
  });
  assert.equal(source.location.hash, fragment);
  assert.equal(source.sessionStorage.getItem(keys.inviteKey), null);
  assert.equal(source.sessionStorage.getItem(keys.returnKey), null);

  const app = tab(fragment, true);
  assert.equal(await prepareWorkspaceLink(app, keys, assert.fail), 'invitation');
  continueInBrowser();
  assert.equal(await pending, 'invitation');
  for (const client of [source, app]) {
    assert.equal(client.location.href, route);
    assert.deepEqual(JSON.parse(client.sessionStorage.getItem(keys.inviteKey)), invite);
    // ORCID redirects to the bare route in the client that chose to continue.
    assert.equal(await prepareWorkspaceLink(client, keys, assert.fail), 'workspace');
    assert.deepEqual(JSON.parse(client.sessionStorage.getItem(keys.inviteKey)), invite);
  }
});

test('a subsequent chat link or invalid invitation supersedes the pending destination', async () => {
  for (const [suffix, expected] of [['?space=' + space, 'workspace'], ['#invite=bad', 'invalid']]) {
    const client = tab(suffix);
    client.sessionStorage.setItem(keys.inviteKey, JSON.stringify(invite));
    client.sessionStorage.setItem(keys.returnKey, '?task=previous-chat');
    assert.equal(await prepareWorkspaceLink(client, keys, assert.fail), expected);
    assert.equal(client.sessionStorage.getItem(keys.inviteKey), null);
    assert.equal(client.sessionStorage.getItem(keys.returnKey), null);
    assert.equal(client.location.href, expected === 'invalid' ? route : route + suffix);
  }
});

test('a host share survives ORCID in its tab and a later invite supersedes it', async () => {
  const state = {...keys, shareKey:'share'};
  const page = tab('#share='+invite[0]+'&space='+space, true);
  assert.equal(await prepareWorkspaceLink(page, state, assert.fail), 'share');
  assert.equal(page.location.href, route);
  assert.equal(await prepareWorkspaceLink(page, state, assert.fail), 'workspace');
  assert.deepEqual(JSON.parse(page.sessionStorage.getItem('share')), invite);
  page.location.hash = '#invite='+invite[0]+'&space='+space;
  assert.equal(await prepareWorkspaceLink(page, state, assert.fail), 'invitation');
  assert.equal(page.sessionStorage.getItem('share'), null);
});

test('an invitation delivered to an open sharing screen replaces it and keeps the destination', async () => {
  const state = {...keys, shareKey:'share'};
  const page = tab('#share='+invite[0]+'&space='+space, true);
  const reloads = [];
  page.location.reload = () => reloads.push(page.location.href);
  assert.equal(await prepareWorkspaceLink(page, state, assert.fail), 'share');
  for (const hash of ['#dm/teammate', '#settings/keys', '']) {
    page.location.hash = hash;
    page.dispatchEvent(new Event('hashchange'));
  }
  assert.deepEqual(reloads, []);

  for (const action of ['invite', 'share']) {
    const link = route + '#' + action + '=' + invite[0] + '&space=' + space;
    page.location.href = link;
    page.dispatchEvent(new Event('hashchange'));
    assert.equal(reloads.shift(), link);
    assert.equal(await prepareWorkspaceLink(page, state, assert.fail), action === 'invite' ? 'invitation' : 'share');
    const key = action === 'invite' ? state.inviteKey : state.shareKey;
    assert.deepEqual(JSON.parse(page.sessionStorage.getItem(key)), invite);
    assert.equal(page.location.href, route);
    assert.deepEqual(reloads, []);
  }
});

test('the router home opens same-site chat and invitation links with their fragments intact', () => {
  const origin = 'https://router.example.org';
  const path = '/connect/' + 'b'.repeat(64) + '/workspace';
  for (const suffix of ['', '?task=some-chat', '#invite=' + invite[0] + '&space=' + space]) {
    assert.equal(workspaceLink(origin + path + suffix, origin), origin + path + suffix);
  }
  for (const invalid of ['text', origin + '/workspace', 'https://other.example' + path,
    'https://name@router.example.org' + path, origin + path + '/other']) {
    assert.equal(workspaceLink(invalid, origin), null);
  }
});

const task = 'aaaaaaaa-2222-3333-4444-555555555555';
function browser() {
  const view = {accept:null, destination:null, invalid:false};
  const handlers = {
    enter:(id, root) => { view.destination = [id, root]; },
    offer:(action, details) => { view.accept = action; view.details = details; },
    invalid:() => { view.invalid = true; }
  };
  return {view, handlers};
}

test('a host outage before or during acceptance leaves the invitation usable', async () => {
  const {view, handlers} = browser();
  let available = false;
  const request = async path => available && path === '/api/invitations/preview'
    ? Response.json({space, task}) : new Response(null, {status:503});
  await assert.rejects(openInvitation(request, invite, handlers), /503/);
  assert.equal(view.accept, null);
  available = true;
  await openInvitation(request, invite, handlers);
  await assert.rejects(view.accept(), /503/);
  assert.equal(view.invalid, false);
  assert.equal(view.destination, null);
});

for (const root of [task, null]) test('a lost '+(root ? 'chat' : 'workspace')+' acknowledgement can be recovered', async () => {
  let accepted = false, attempts = 0;
  const request = async (path, options) => {
    if (path === '/api/invitations/preview') {
      assert.deepEqual(JSON.parse(options.body), {token:invite[0]});
      return Response.json({space, task:root, title:'Assay', accepted});
    }
    assert.equal(path, '/join/' + invite[0]);
    attempts++;
    accepted = true;
    throw new Error('Disconnected');
  };
  const first = browser();
  await openInvitation(request, invite, first.handlers);
  assert.equal(first.view.details.title, 'Assay');
  await assert.rejects(first.view.accept(), /Disconnected/);
  const second = browser();
  await openInvitation(request, invite, second.handlers);
  assert.deepEqual(second.view.destination, [space, root]);
  assert.equal(second.view.accept, null);
  assert.equal(attempts, 1);
});

test('accept only the confirmed destination, handle expired and mismatched chat links', async () => {
  for (const root of [task, null]) for (const status of [303, 400]) {
    const {view, handlers} = browser();
    const request = async path => path === '/api/invitations/preview' ? Response.json({space, task:root})
      : new Response(null, {status, headers:{Location:'/workspace?space='+space+(root ? '&task='+root : '')}});
    await openInvitation(request, invite, handlers);
    await view.accept();
    assert.equal(view.invalid, status === 400);
    assert.deepEqual(view.destination, status === 303 ? [space, root] : null);
  }
  const {view, handlers} = browser();
  await openInvitation(async () => Response.json({space:task,task}), invite, handlers);
  assert.ok(view.invalid && !view.accept);
});
