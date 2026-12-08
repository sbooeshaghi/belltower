import assert from 'node:assert/strict';
import test from 'node:test';
import {openInvitation} from './invitation.mjs';
import {workspaceLink} from './home.mjs';

const space = '2c666e68-d388-4439-b315-bf2065db040f';
const invite = ['a'.repeat(43), space];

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

function browser() {
  const view = {accept:null, space:null, invalid:false};
  const handlers = {
    enter:id => { view.space = id; },
    offer:action => { view.accept = action; },
    invalid:() => { view.invalid = true; }
  };
  return {view, handlers};
}

test('a host outage before or during acceptance leaves the invitation usable', async () => {
  const {view, handlers} = browser();
  let status = 503;
  const request = async (path, options) => {
    if (options?.method !== 'POST') return new Response(null, {status});
    assert.equal(path, '/join/' + invite[0]);
    return new Response(null, {status:503});
  };
  await assert.rejects(openInvitation(request, invite, handlers), /503/);
  assert.equal(view.accept, null);
  status = 404;
  await openInvitation(request, invite, handlers);
  await assert.rejects(view.accept(), /503/);
  assert.equal(view.invalid, false);
  assert.equal(view.space, null);
});

test('reopening after losing the redemption response enters as a member exactly once', async () => {
  let member = false, attempts = 0;
  const request = async (path, options) => {
    if (!options) {
      assert.equal(path, '/api/workspace?space=' + space);
      return new Response(null, {status:member ? 200 : 404});
    }
    attempts++;
    member = true;
    throw new Error('Disconnected');
  };
  const first = browser();
  await openInvitation(request, invite, first.handlers);
  await assert.rejects(first.view.accept(), /Disconnected/);
  const second = browser();
  await openInvitation(request, invite, second.handlers);
  assert.equal(second.view.space, space);
  assert.equal(second.view.accept, null);
  assert.equal(attempts, 1);
});

test('acceptance follows the confirmed workspace and an expired link asks for another', async () => {
  const confirmed = 'aaaaaaaa-2222-3333-4444-555555555555';
  for (const status of [303, 400]) {
    const {view, handlers} = browser();
    const request = async (path, options) => new Response(null, options
      ? {status, headers:{Location:'/workspace?space=' + confirmed}} : {status:404});
    await openInvitation(request, invite, handlers);
    await view.accept();
    assert.equal(view.invalid, status === 400);
    assert.equal(view.space, status === 303 ? confirmed : null);
  }
});
