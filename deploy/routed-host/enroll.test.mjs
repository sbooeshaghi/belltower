import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const script = await readFile(new URL('./enroll.mjs', import.meta.url), 'utf8');
const pin = 'a'.repeat(64), challenge = 'b'.repeat(64);
const origin = 'opensci.chat', route = '/connect/' + pin + '/workspace';

function page(hash, storage, fetch) {
  const elements = new Map();
  const document = {getElementById(id) {
    if (!elements.has(id)) elements.set(id, {hidden:true});
    return elements.get(id);
  }};
  const location = {hash, host:origin, pathname:'/connect/desktop', assign(path) {this.next = path;}};
  const sessionStorage = {getItem:k => storage.get(k), setItem:(k,v) => storage.set(k,v),
                          removeItem:k => storage.delete(k)};
  const done = vm.runInNewContext(script, {document, location, sessionStorage, URLSearchParams,
    fetch, history:{replaceState() {location.hash = '';}},
    setTimeout:callback => setImmediate(callback)});
  return {done, element:id => document.getElementById(id), location};
}

test('a server approval survives ORCID and opens the matching route only when connected', async () => {
  const storage = new Map();
  const first = page('#' + new URLSearchParams({pin, challenge, client:'headless'}), storage,
                     async () => new Response(null, {status:401}));
  await first.done;
  assert.equal(first.element('title').textContent, 'Connect your server');
  first.element('action').onclick();
  assert.equal(first.location.next, '/connect/login/desktop');
  let probes = 0;
  const returned = page('', storage, async (path, init) => {
    if (path.endsWith('/account')) return Response.json({subject:'0000-0000-0000-0001', name:'Ada'});
    if (path.endsWith('/approve')) {
      assert.deepEqual([...init.body], [['pin', pin], ['challenge', challenge], ['subject', '0000-0000-0000-0001']]);
      return new Response();
    }
    assert.equal(path, '/connect/hosts/' + pin);
    assert.equal(returned.element('clients').hidden, true);
    probes++;
    if (probes === 1) return new Response(null,{status:404});
    if (probes === 2) return Response.json({code:'host_offline'},{status:503});
    return Response.json({certificate:'test'});
  });
  await returned.done;
  assert.equal(returned.element('action').textContent, 'Approve server');
  assert.equal(returned.element('code').textContent, 'BBBBBBBB');
  await returned.element('action').onclick();
  assert.equal(probes, 3);
  assert.equal(returned.element('clients').hidden, false);
  assert.equal(returned.element('desktop').href, 'belltower://' + origin + route);
  assert.equal(returned.element('browser').href, route);
  assert.equal(storage.size, 0);
});

test('desktop sharing still hands control back to the app after approval', async () => {
  const p = page('#' + new URLSearchParams({pin, challenge}), new Map(), async path => {
    assert.ok(path.endsWith('/account') || path.endsWith('/approve'));
    return Response.json({subject:'0000-0000-0000-0001', name:'Ada'});
  });
  await p.done;
  await p.element('action').onclick();
  assert.equal(p.element('clients').hidden, true);
  assert.match(p.element('context').textContent, /open in Belltower/);
});

test('a switch after preview shows the new account and requires a second click', async () => {
  let current = 'Ada';
  const attempts = [];
  const p = page('#' + new URLSearchParams({pin, challenge}), new Map(), async (path, options) => {
    if (path.endsWith('/account')) return Response.json({subject:current, name:current});
    const subject = options.body.get('subject');
    attempts.push(subject);
    return new Response(null, {status:subject === current ? 200 : 409});
  });
  await p.done;
  assert.match(p.element('identity').textContent, /Ada/);
  current = 'Lin';
  await p.element('action').onclick();
  assert.deepEqual(attempts, ['Ada']);
  assert.match(p.element('identity').textContent, /Lin/);
  assert.equal(p.element('action').disabled, false);
  await p.element('action').onclick();
  assert.deepEqual(attempts, ['Ada', 'Lin']);
});
