import assert from 'node:assert/strict';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {fingerprint, protectedStore, seal, transferHistory, unseal, unsealMessage} from './inbox-crypto.mjs';
import {outbox} from './inbox-outbox.mjs';

async function testDevice(subject) {
  const {privateKey, publicKey} = await crypto.subtle.generateKey({
    name:'RSA-OAEP', hash:'SHA-256', modulusLength:3072, publicExponent:new Uint8Array([1, 0, 1]),
  }, false, ['encrypt', 'decrypt']);
  const {kty, n, e} = await crypto.subtle.exportKey('jwk', publicKey);
  return {subject, privateKey, id:crypto.randomUUID(), key:JSON.stringify({kty, n, e})};
}

function memoryStorage() {
  return Object.create({
    getItem(k) { return this[k] ?? null; },
    setItem(k,v) { this[k] = v; },
    removeItem(k) { delete this[k]; },
  });
}

test('queued text is private, scoped and recoverable when the send response is lost', async () => {
  const [alice,bob] = await Promise.all(['alice','bob'].map(testDevice));
  const room = {id:'pair',state:'ready',people:[alice,bob]};
  const storage = memoryStorage();
  const locks = {request:(_,f) => f()};
  let devices = room.people.map(d => ({...d,approved:true}));
  const attempts = [];
  let seq = null;
  async function api(op,body) {
    if (op === 'recipients') return {devices};
    if (op === 'receipt') return {seq};
    assert.equal(op,'send');
    attempts.push(body);
    if (attempts.length === 1) throw new DOMException('Send timed out','TimeoutError');
    throw new TypeError('connection lost');
  }
  const open = device => outbox(device,api,storage,locks);
  const text = 'Important offline message';
  const canceled = await open(alice).queue(room,text);
  assert.ok(!JSON.stringify(storage).includes(text));
  assert.equal((await open(alice).pending(room.id))[0].text,text);
  assert.deepEqual(await open(bob).pending(room.id),[]);
  await open(alice).cancel(canceled);
  assert.deepEqual(await open(alice).pending(room.id),[]);
  const operation = await open(alice).queue(room,text);
  storage.setItem(open(alice).prefix+'bad','{');
  await assert.rejects(open(alice).flush([room]), {name:'TimeoutError'});
  assert.equal((await open(alice).pending(room.id))[0].status,'uncertain');
  await open(alice).flush([room]);
  assert.equal(attempts.length,1);
  await assert.rejects(open(alice).flush([room],operation), TypeError);
  assert.deepEqual(attempts[0],attempts[1]);
  seq = 2;
  await open(alice).flush([room]);
  assert.equal(attempts.length,2);
  assert.deepEqual(await open(alice).pending(room.id),[]);
  await open(alice).queue(room,text,'z');
  devices = devices.slice(0,1);
  const saved = {id:'saved',state:'ready',people:[alice]};
  await open(alice).queue(saved,text,'a');
  await assert.rejects(open(alice).flush([room,saved]), TypeError);
  assert.equal(attempts.length,3);
  assert.equal(attempts[2].room,saved.id);
  const [failed] = await open(alice).pending(room.id);
  assert.equal(failed.status,'failed');
  assert.equal(failed.reason,'devices_changed');
});

test('only approved devices open a General JWE matching its account journal entry', async () => {
  const [alice, bob] = await Promise.all(['alice', 'bob'].map(testDevice));
  const recipients = [alice, bob].map(({subject, id, key}) => ({subject, id, key, approved:true}));
  const message = {room:crypto.randomUUID(), author:alice.subject, operation:crypto.randomUUID(), text:'Pilot 🍒\n"study"'};
  const entry = {...message, device:alice.id};
  const envelope = await seal(alice, recipients, message);
  assert.equal(envelope.includes('Pilot'), false);
  const jwe = JSON.parse(envelope);
  assert.deepEqual(JSON.parse(Buffer.from(jwe.protected, 'base64url')), {alg:'RSA-OAEP-256', enc:'A256GCM'});
  assert.deepEqual(jwe.recipients.map(r => r.header), [{kid:alice.id}, {kid:bob.id}]);
  for (const device of [alice, bob]) {
    assert.equal(await unseal(device, envelope, entry), message.text);
  }
  for (const field of ['author', 'operation', 'room', 'device']) {
    await assert.rejects(unseal(bob, envelope, {...entry, [field]:crypto.randomUUID()}));
  }
  await assert.rejects(unseal(bob, JSON.stringify({...jwe, recipients:[jwe.recipients[1]]}), entry));
  await assert.rejects(unseal(bob, JSON.stringify({...jwe, tag:'A'.repeat(22)}), entry));
  await assert.rejects(unseal(bob, JSON.stringify(message), entry));
  await assert.rejects(unseal({...alice, id:bob.id}, envelope, entry));

  const queued = await seal(alice, [alice], message);
  assert.equal(await unseal(alice, queued, message), message.text);
  await assert.rejects(unseal(bob, queued, message));
  assert.equal(await fingerprint(alice), await fingerprint(recipients[0]));
  assert.notEqual(await fingerprint(alice), await fingerprint(bob));
  const [self, peer] = recipients;
  for (const invalid of [[peer], [self, peer, peer], [self, {...peer, approved:false}],
    [{...self, key:bob.key}, peer], [self, {...peer, key:'{}'}]]) {
    await assert.rejects(seal(alice, invalid, message));
  }
  await assert.rejects(seal(alice, recipients, {...message, author:'bob'}));
});

test('history transfer grants only authenticated messages to another approved device of the same account', async () => {
  const [source,target,next,peer] = await Promise.all(['a','a','a','b'].map(testDevice));
  const approved = ({id,key,subject}) => ({id,key,subject,approved:true});
  const message = {room:'direct',author:'b',operation:'first',text:'Private result'};
  const envelope = await seal(peer,[approved(peer),approved(source)],message);
  const row = {seq:1,author:'b',operation:'first',device:peer.id,envelope};
  const jwe = JSON.parse(envelope);
  const reordered = JSON.stringify({...jwe,recipients:[...jwe.recipients].reverse()});
  const damaged = JSON.stringify({...jwe,tag:'A'.repeat(22)});
  const already = await seal(peer,[peer,source,target].map(approved),{...message,operation:'latest'});
  const rows = [row,{...row,seq:2,envelope:reordered},{...row,seq:3,envelope:damaged},
    {...row,seq:4,device:source.id},{...row,seq:5,operation:'other'},
    {...row,seq:6,envelope:await seal(peer,[peer],message)},
    {...row,seq:7,operation:'latest',envelope:already}];
  const rooms = [{id:'direct',state:'ready',last:rows.length}];
  for (const invalid of [approved(peer),approved(source),{...approved(target),approved:false}]) {
    await assert.rejects(transferHistory(source,invalid,rooms,assert.fail),/approved device/);
  }
  await assert.rejects(unseal(target,envelope,{...row,room:'direct'}));
  let grant;
  async function api(op,body) {
    if (op === 'history') return {messages:rows};
    assert.equal(op,'recover');
    grant = body.keys[0].encrypted_key;
    assert.match(grant,/^[A-Za-z0-9_-]{512}$/);
    assert.deepEqual(body,{room:'direct',id:target.id,keys:[{seq:1,encrypted_key:grant}]});
    return {added:1};
  }
  assert.deepEqual(await transferHistory(source,approved(target),rooms,api),
    {added:1,skipped:5,processed:7,total:7});
  const entry = {...row,room:'direct',recovery_key:grant};
  assert.equal(await unseal(target,envelope,entry),message.text);
  assert.equal(await unseal(source,envelope,entry),message.text);
  await assert.rejects(unseal(next,envelope,entry));
  await assert.rejects(unseal(target,reordered,entry));
  await assert.rejects(unseal(target,damaged,entry));
  for (const field of ['author','operation','room','device'])
    await assert.rejects(unseal(target,envelope,{...entry,[field]:'wrong'}));

  // A restored device can in turn grant access without the original device.
  let second;
  await transferHistory(target,approved(next),[{...rooms[0],last:1}],async (op,body) => {
    if (op === 'history') return {messages:[entry]};
    second = body.keys[0].encrypted_key;
    return {added:1};
  });
  assert.equal(await unseal(next,envelope,{...entry,recovery_key:second}),message.text);
});

test('history transfer pages to the snapshot boundary and counts only committed new grants', async () => {
  const [source,target] = await Promise.all(['a','a'].map(testDevice));
  target.approved = true;
  const room = 'saved';
  const rooms = [{id:room,state:'ready',last:51},{id:'pending',state:'incoming',last:1}];
  const rows = await Promise.all(Array.from({length:52},async (_,i) => {
    const entry = {seq:i+1,device:source.id,author:'a',operation:String(i)};
    return {...entry,envelope:await seal(source,[source],{...entry,room,text:'Note'})};
  }));
  const batches = [], progress = [];
  async function api(op,body) {
    assert.equal(body.room,room);
    if (op === 'history') return {messages:rows.slice(body.after,body.after+50)};
    assert.equal(op,'recover');
    batches.push(body.keys.map(k => k.seq));
    return {added:batches.length === 1 ? 0 : 1};
  }
  await transferHistory(source,target,rooms,api,p => progress.push(p));
  assert.deepEqual(batches,[Array.from({length:50},(_,i) => i+1),[51]]);
  assert.deepEqual(progress,[{added:0,skipped:0,processed:50,total:51},{added:1,skipped:0,processed:51,total:51}]);
  await assert.rejects(transferHistory(source,target,rooms,async () => ({messages:[rows[1]]})),/incomplete/);
  await assert.rejects(transferHistory(source,target,rooms,async op => {
    if (op === 'history') return {messages:[rows[0]]};
    throw new Error('revoked');
  },assert.fail),/revoked/);
});

test('two tabs agree on a nonexportable device across reloads and account switches', {
  skip: !process.env.PLAYWRIGHT_MODULE || !process.env.CHROME_EXECUTABLE,
}, async () => {
  const {chromium} = await import(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE});
  try {
    const context = await browser.newContext();
    await context.route('**/*', route => {
      const path = new URL(route.request().url()).pathname;
      if (path === '/') return route.fulfill({contentType:'text/html', body:'<!doctype html>'});
      if (!['/inbox-crypto.mjs', '/inbox-jose.mjs'].includes(path)) return route.abort();
      return route.fulfill({path:fileURLToPath(new URL('.' + path, import.meta.url)), contentType:'text/javascript'});
    });
    const tabs = await Promise.all([context.newPage(), context.newPage()]);
    await Promise.all(tabs.map(tab => tab.goto('https://inbox.test/')));
    const open = (tab, subject) => tab.evaluate(async subject => {
      const {openDevice, fingerprint} = await import('/inbox-crypto.mjs');
      const device = await openDevice(subject);
      return {
        registered:JSON.parse(JSON.stringify(device)), fingerprint:await fingerprint(device),
        secret:device.secret, extractable:device.privateKey.extractable,
      };
    }, subject);
    const [one, two] = await Promise.all(tabs.map(tab => open(tab, 'alice')));
    assert.deepEqual(one, two);
    assert.deepEqual(Object.keys(one.registered).sort(), ['id', 'key', 'name']);
    assert.deepEqual(Object.keys(JSON.parse(one.registered.key)).sort(), ['e', 'kty', 'n']);
    assert.equal(one.extractable, false);
    assert.match(one.secret, /^[a-zA-Z0-9_-]{43}$/);
    const tab = tabs[0];
    const envelope = await tab.evaluate(async () => {
      const {openDevice, seal} = await import('/inbox-crypto.mjs');
      const device = await openDevice('alice');
      return seal(device, [device], {room:'saved', author:'alice', operation:'draft', text:'Private draft'});
    });
    assert.equal(envelope.includes(one.secret), false);
    const other = await open(tab, 'bob');
    assert.notEqual(other.fingerprint, one.fingerprint);
    assert.notEqual(other.secret, one.secret);
    await tab.reload();
    assert.deepEqual(await open(tab, 'alice'), one);
    assert.equal(await tab.evaluate(async envelope => {
      const {openDevice, unseal} = await import('/inbox-crypto.mjs');
      return unseal(await openDevice('alice'), envelope, {room:'saved', author:'alice', operation:'draft'});
    }, envelope), 'Private draft');
    assert.equal(await tab.evaluate(async () => {
      const {openDevice} = await import('/inbox-crypto.mjs');
      return await openDevice('never-enrolled',null,true);
    }), null);
    assert.equal(await tab.evaluate(async envelope => {
      const {openDevice,transferHistory,unseal} = await import('/inbox-crypto.mjs');
      const first = await openDevice('alice');
      const replacement = await openDevice('alice',first.id);
      const entry = {seq:1,room:'saved',author:'alice',operation:'draft',device:first.id};
      const target = {...replacement,subject:'alice',approved:true};
      await transferHistory(first,target,[{id:'saved',state:'ready',last:1}],async (op,body) => {
        if (op === 'history') return {messages:[{...entry,envelope}]};
        entry.recovery_key = body.keys[0].encrypted_key;
        return {added:1};
      });
      return unseal(await openDevice('alice'),envelope,entry);
    },envelope),'Private draft');
  } finally {
    await browser.close();
  }
});

test('a later presence supersedes an undelivered join, including across reload',async () => {
  const owner=await testDevice('owner');
  const room={id:'notes',state:'ready',people:[owner]};
  const storage=memoryStorage();
  const delivered=[];
  let fail=true;
  const api=async (op,body) => {
    if (op==='recipients') return {devices:[owner]};
    if (op==='receipt') return {seq:null};
    if (fail) throw new Error('offline');
    assert.equal(body.presence,true);
    delivered.push(body.operation);
  };
  const open=()=>outbox(owner,api,storage,{request:(_,f)=>f()});
  const join=await open().queue(room,'Added agent',undefined,{presence:'joined',host:'Atlas'});
  await assert.rejects(open().flush([room]),/offline/);
  const left=await open().queue(room,'Removed agent',undefined,{presence:'left',host:'Atlas'});
  fail=false;
  await open().flush([room]);
  await open().flush([room],join);
  assert.deepEqual(delivered,[left]);
});

test('private answers remain sealed until host revalidation and survive a device change',async () => {
  const [owner,peer,other]=await Promise.all(['owner','peer','peer'].map(testDevice));
  const room={id:'pair',state:'ready',people:[owner,peer]};
  const storage=memoryStorage();
  const store=protectedStore(owner,storage);
  await store.write('draft',{text:'private draft'});
  assert.equal(await protectedStore(peer,storage).read('draft'),null);
  assert.equal((await store.read('draft')).text,'private draft');
  for (const d of [owner,peer,other]) d.approved=true;
  let devices=[owner,peer], sets=[], checks=0;
  const api=async (op,body) => {
    if (op==='recipients') return {devices};
    if (op==='receipt') return {seq:null};
    sets.push(body);
    if (sets.length===1) throw Object.assign(new Error('rotated'),{code:'devices_changed'});
  };
  const locks={request:(_,f)=>f()};
  const open=()=>outbox(owner,api,storage,locks);
  const response=await open().queue(room,'private answer',undefined,{agent:true,replyTo:'request',outcome:'truncated'});
  assert.doesNotMatch(JSON.stringify(storage),/private (draft|answer)/);
  assert.deepEqual(await open().pending(room.id),[]);
  await open().flush([room]);
  await open().flush([room],response);
  assert.equal(sets.length,0);
  const authorize=async()=>{ checks++; };
  await assert.rejects(open().flush([room],response,authorize),/rotated/);
  // A damaged outer flag must never turn a private answer into a normal send.
  const key=open().prefix+response;
  const saved=storage[key];
  storage[key]=JSON.stringify({...JSON.parse(saved),privateReply:false});
  await assert.rejects(open().flush([room],response),/Invalid outbox record/);
  assert.equal(sets.length,1);
  storage[key]=saved;
  devices=[owner,other];
  await open().flush([room],response,authorize);
  assert.equal(checks,2);
  assert.equal(sets.length,2);
  assert.equal(sets[1].operation,response);
  const entry={...sets[1],author:'owner'};
  const content=await unsealMessage(other,entry.envelope,entry);
  assert.equal(content.outcome,'truncated');
  assert.equal(content.text,'private answer');
  await assert.rejects(unsealMessage(peer,entry.envelope,entry));
  assert.equal(open().contains(response),false);
});
