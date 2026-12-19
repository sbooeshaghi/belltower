// Only sealed bytes enter local storage. Each record belongs to a single
// account and browser device. Web Locks serialize retries across its tabs.
import {audience, seal, unsealMessage} from './inbox-crypto.mjs';

const ordered = records => records.sort((a,b) => a.order-b.order);

export function outbox(device, api, storage = localStorage, locks = navigator.locks) {
  const author = device.subject;
  const prefix = 'opensci.outbox.' + author + '.' + device.id + '.';
  const key = item => prefix + item.operation;
  const persist = item => storage.setItem(key(item), JSON.stringify(item));
  function read(operation) {
    try {
      const item = JSON.parse(storage.getItem(prefix + operation) || 'null');
      if (item?.operation === operation) return item;
    } catch { /* Damaged local entries cannot hold up other conversations. */ }
  }
  function all() {
    return ordered(Object.keys(storage).filter(k => k.startsWith(prefix))
      .map(k => read(k.slice(prefix.length))).filter(item => item?.author === author && item.device === device.id));
  }
  // Only task delivery waits for a host. Keep its lock independent of
  // ordinary conversation delivery, even on the same device.
  const exclusive = (operation,f) => locks.request(
    operation && read(operation)?.privateReply ? prefix+operation : prefix, f);
  const erase = item => storage.removeItem(key(item));

  async function queue(room, text, operation = crypto.randomUUID(), metadata = {}) {
    if (room?.state !== 'ready' || !text.trim() || new TextEncoder().encode(text).length > 32768)
      throw new Error('Enter a message of up to 32 KiB.');
    const item = {operation, author, device:device.id, room:room.id,
      people:audience(room), created:Date.now(), status:'queued'};
    // Automatic answers can only leave through the still-authorized task.
    if (metadata.agent) item.privateReply = true;
    if (metadata.presence) item.presence = true;
    item.envelope = await seal(device, [device], {...item, text, ...metadata});
    // Two tabs (or two quick sends) can share one millisecond. Order by
    // local admission, independently of the lock held during network I/O.
    const enqueue = () => locks.request(prefix+'enqueue', () => {
      if (read(operation)) throw new Error('This answer is already queued.');
      const records=all();
      item.order = (records.at(-1)?.order || 0) + 1;
      persist(item);
      // An old failed join must not be retried after a later removal.
      if (item.presence) {
        for (const old of records) if (old.room===room.id && old.presence) erase(old);
      }
      return item.operation;
    });
    return item.presence ? exclusive(null,enqueue) : enqueue();
  }

  async function content(item) {
    try {
      const message=await unsealMessage(device,item.envelope,item);
      if (message.agent===!!item.privateReply && !!message.presence===!!item.presence) return message;
    } catch { /* Treat unreadable or inconsistent records as failed. */ }
    throw Object.assign(new Error('Invalid outbox record.'),{code:'invalid'});
  }

  async function pending(room) {
    return Promise.all(all().filter(item => item.room === room && !item.privateReply).map(async item => {
      try { return {...item,...await content(item)}; }
      catch { return {...item,status:'failed',text:'This queued message is unreadable.'}; }
    }));
  }

  async function deliver(item, explicit, authorize) {
    const {room, operation} = item;
    // Mark the attempt before network I/O. If a tab dies here, read the
    // receipt on recovery. Only an explicit retry may repeat the original POST.
    if (item.status !== 'queued') {
      if ((await api('receipt',{room,operation})).seq != null) { erase(item); return; }
      if (!explicit) return;
    }
    const {devices} = await api('recipients',{room});
    const ids = devices.map(d => d.id).sort();
    const changed = item.recipients && item.recipients.join(',') !== ids.join(',');
    if ([...new Set(devices.map(d => d.subject))].sort().join(',') !== item.people ||
        (changed && !item.privateReply)) {
      throw Object.assign(new Error(), {code:'devices_changed'});
    }
    // An authorized retry has just checked the receipt. A device change
    // can rewrap the same private reply for the same people, never new ones.
    const message=await content(item);
    if (!item.recipients || changed) {
      item.envelope = await seal(device,devices,{...item,...message});
      item.recipients = ids;
    }
    if (item.privateReply) await authorize();
    item.status = 'uncertain';
    persist(item);
    await api('send',{room,operation,device:device.id,envelope:item.envelope,recipients:item.recipients,presence:item.presence});
    erase(item);
  }

  return {queue, pending, prefix,
    contains:operation => !!read(operation),
    hasPending:() => all().some(item => !item.privateReply && item.status !== 'failed'),
    cancel(operation) {
      return exclusive(operation,async () => {
        const item = read(operation);
        if (item) erase(item);
      });
    },
    flush(rooms, operation, authorize) {
      return exclusive(operation,async () => {
        for (const item of all()) {
          if (operation && item.operation !== operation) continue;
          if (item.privateReply && !(operation && authorize)) continue;
          const room = rooms.find(r => r.id === item.room);
          if (room?.state !== 'ready') continue;
          if (item.status === 'failed' && !operation) continue;
          try {
            await deliver(item, !!operation, authorize);
          } catch (error) {
            // A single conversation can lose access or a recipient device
            // without interrupting the rest of this account's delivery.
            if (typeof error.code !== 'string' || ['unavailable','device_pending'].includes(error.code)) throw error;
            item.status = 'failed';
            item.reason = error.code;
            persist(item);
            if (operation) throw error;
          }
        }
      });
    },
  };
}
