// OpenSci authenticates the sender and supplies the approved key directory.
// General JWE protects the text and binds it to that account journal entry.
// It does not sign messages or protect against a malicious client origin.
import {GeneralEncrypt, generalDecrypt, base64url, calculateJwkThumbprint} from './inbox-jose.mjs';

const algorithm = {name:'RSA-OAEP', hash:'SHA-256'};
const header = {alg:'RSA-OAEP-256', enc:'A256GCM'};

async function generateDevice() {
  const {publicKey, privateKey} = await crypto.subtle.generateKey({
    ...algorithm, modulusLength:3072, publicExponent:new Uint8Array([1, 0, 1]),
  }, false, ['encrypt', 'decrypt']);
  const {kty, n, e} = await crypto.subtle.exportKey('jwk', publicKey);
  const id = crypto.randomUUID();
  return {
    id, key:JSON.stringify({kty, n, e}), privateKey,
    name:(navigator.userAgent.includes('BelltowerDesktop/') ? 'Belltower on Mac' : 'Browser') + ' · ' + id.slice(-6),
    secret:base64url.encode(crypto.getRandomValues(new Uint8Array(32))),
  };
}

// Generate outside the transaction. A second tab may win the race while
// WebCrypto runs, so check again in the same transaction as the insert.
function readOrCreate(db, subject, candidate, replace) {
  return new Promise((resolve, reject) => {
    const tx = db.transaction('devices', candidate ? 'readwrite' : 'readonly');
    const store = tx.objectStore('devices');
    const read = store.get(subject);
    let changed = false;
    read.onsuccess = () => {
      if (!read.result && candidate) store.add(candidate, subject);
      if (replace && read.result?.id === replace) {
        changed = true;
        store.put(candidate, subject);
      }
    };
    tx.oncomplete = () => resolve(changed ? candidate : read.result ?? candidate);
    tx.onabort = () => reject(tx.error);
  });
}

export async function openDevice(subject, replace, existingOnly=false) {
  if (!identifier(subject)) throw new Error('Sign in to use messages.');
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('opensci-inbox-devices', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('devices');
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  try {
    const entry = replace
      ? await readOrCreate(db, subject, await generateDevice(), replace)
      : await readOrCreate(db, subject) ?? (existingOnly ? null : await readOrCreate(db, subject, await generateDevice()));
    if (!entry) return null;
    const {id, key, name, privateKey, secret} = entry;
    // Object spread and JSON serialization must only expose registration data.
    return Object.defineProperties({id, key, name}, {
      subject:{value:subject}, privateKey:{value:privateKey}, secret:{value:secret},
    });
  } finally {
    db.close();
  }
}

export const audience = room => room.people.map(p => p.subject).sort().join(',');

// Keep drafts, unresolved operations and private source references bound to
// their original browser identity. A different record cannot be substituted.
export function protectedStore(device, storage = localStorage) {
  const prefix = 'opensci.local.' + device.subject + '.' + device.id + '.';
  const fields = room => ({room,author:device.subject,device:device.id,operation:room});
  return {
    async read(key) {
      const envelope = storage.getItem(prefix+key);
      if (!envelope) return null;
      return JSON.parse(await unseal(device,envelope,fields(key)));
    },
    async write(key,value) {
      const envelope = await seal(device,[device],{...fields(key),text:JSON.stringify(value)});
      storage.setItem(prefix+key,envelope);
    },
    async remove(key) { storage.removeItem(prefix+key); }
  };
}

function publicJwk(device) {
  const key = JSON.parse(device.key);
  if (key.kty !== 'RSA' || key.e !== 'AQAB' || typeof key.n !== 'string' ||
      !/^[A-Za-z0-9_-]{512}$/.test(key.n) || Object.keys(key).length !== 3) {
    throw new Error('Invalid inbox public key.');
  }
  return key;
}

export async function fingerprint(device) {
  return calculateJwkThumbprint(publicJwk(device));
}

function identifier(value) {
  return typeof value === 'string' && value.length > 0;
}

export async function seal(device, recipients, {room, author, operation, text, agent, request, replyTo, model, failed, outcome, presence, host}) {
  const audience = recipients.map(r => r.id);
  const self = recipients.find(r => r.id === device.id);
  if (![room, author, operation, ...audience].every(identifier) || typeof text !== 'string' ||
      device.subject !== author || self?.key !== device.key || self.subject !== author ||
      new Set(audience).size !== audience.length ||
      recipients.some(r => r.approved !== true && !(r === device && recipients.length === 1))) {
    throw new Error('Invalid message or unapproved audience.');
  }
  const payload = {room, author, operation, device:device.id, audience, text};
  // Only a local user action can authorize work, never these display fields.
  if (request) payload.request = request;
  if (presence) Object.assign(payload,{presence,host});
  if (agent === true) Object.assign(payload,{kind:'shared_answer',replyTo,model,failed,outcome});
  const jwe = new GeneralEncrypt(new TextEncoder().encode(JSON.stringify(payload))).setProtectedHeader(header);
  for (const recipient of recipients) {
    const key = await crypto.subtle.importKey('jwk', publicJwk(recipient), algorithm, false, ['encrypt']);
    jwe.addRecipient(key).setUnprotectedHeader({kid:recipient.id});
  }
  return JSON.stringify(await jwe.encrypt());
}

async function authenticate(device, jwe, {room, author, operation, device:sender, recovery_key}) {
  const audience = jwe.recipients.map(r => r.header.kid);
  // A grant supplies a key for decryption only. The authenticated audience
  // must still match the original envelope, including its order.
  const mine = jwe.recipients.find(r => r.header.kid === device.id) ??
    {header:{kid:device.id},encrypted_key:recovery_key};
  if (!identifier(mine.encrypted_key) || new Set(audience).size !== audience.length)
    throw new Error('Message unavailable on this device.');
  const {plaintext, protectedHeader} = await generalDecrypt({...jwe, recipients:[mine]}, device.privateKey, {
    keyManagementAlgorithms:[header.alg], contentEncryptionAlgorithms:[header.enc],
  });
  const payload = JSON.parse(new TextDecoder('utf-8', {fatal:true}).decode(plaintext));
  if (protectedHeader?.alg !== header.alg || protectedHeader.enc !== header.enc ||
      ![room, author, operation, ...audience].every(identifier) ||
      payload.room !== room || payload.author !== author || payload.operation !== operation ||
      !audience.includes(payload.device) || (sender !== undefined && payload.device !== sender) ||
      JSON.stringify(payload.audience) !== JSON.stringify(audience) || typeof payload.text !== 'string') {
    throw new Error('Message does not match its journal entry.');
  }
  const decoded = {text:payload.text,agent:payload.kind === 'shared_answer',encryptedKey:mine.encrypted_key};
  if (typeof payload.request === 'string') decoded.request = payload.request.slice(0,128);
  if (['joined','left'].includes(payload.presence) && typeof payload.host === 'string') {
    decoded.presence = payload.presence;
    decoded.host = payload.host.slice(0,128);
  }
  if (decoded.agent && typeof payload.replyTo === 'string') {
    decoded.replyTo = payload.replyTo;
    decoded.failed = payload.failed === true;
    if (['stopped','truncated','on_host'].includes(payload.outcome)) decoded.outcome = payload.outcome;
    if (typeof payload.model === 'string') decoded.model = payload.model.slice(0,128);
  }
  return decoded;
}

export async function unsealMessage(device, envelope, entry) {
  const {encryptedKey,...content} = await authenticate(device,JSON.parse(envelope),entry);
  return content;
}

export async function unseal(device, envelope, entry) {
  return (await authenticate(device,JSON.parse(envelope),entry)).text;
}

// Enrolled private keys permit decrypt only. Keep the short-lived content
// key here and clear it even if encryption for the new device fails.
async function rewrap(privateKey, encryptedKey, destination) {
  const key = new Uint8Array(await crypto.subtle.decrypt(algorithm,privateKey,base64url.decode(encryptedKey)));
  try {
    if (key.length !== 32) throw new Error('Invalid message key.');
    return base64url.encode(new Uint8Array(await crypto.subtle.encrypt(algorithm,destination,key)));
  } finally {
    key.fill(0);
  }
}

export async function transferHistory(device, target, rooms, api, progress) {
  const {id,approved,subject} = target;
  if (!identifier(id) || id === device.id || approved !== true ||
      !identifier(subject) || subject !== device.subject)
    throw new Error('Choose another approved device on this account.');
  const destination = await crypto.subtle.importKey('jwk', publicJwk(target), algorithm, false, ['encrypt']);
  const snapshot = rooms.filter(r => r.state === 'ready').map(({id,last}) => ({room:id,last}));
  const counts = {added:0,skipped:0,processed:0,total:snapshot.reduce((n,r) => n+r.last,0)};
  for (const {room,last} of snapshot) {
    let after = 0;
    while (after < last) {
      const {messages} = await api('history',{room,after});
      if (!messages.length || messages.length > 50 || messages.some((row,i) => row.seq !== after+i+1))
        throw new Error('History is incomplete. Reopen Messages.');
      const keys = [];
      for (const row of messages) {
        if (row.seq > last) break;
        after = row.seq;
        counts.processed++;
        let encryptedKey;
        try {
          const jwe = JSON.parse(row.envelope);
          if (jwe.recipients.some(r => r.header.kid === id)) continue;
          if (!identifier(row.device)) throw new Error('Missing sender.');
          ({encryptedKey} = await authenticate(device,jwe,{...row,room}));
        } catch {
          // This device may itself lack earlier history. Never grant a key
          // for a message it couldn't authenticate against the journal.
          counts.skipped++;
          continue;
        }
        keys.push({seq:row.seq,encrypted_key:await rewrap(device.privateKey,encryptedKey,destination)});
      }
      if (keys.length) {
        const {added} = await api('recover',{room,id,keys});
        counts.added += added;
      }
      progress?.({...counts});
    }
  }
  return counts;
}
