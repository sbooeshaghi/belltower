import {sameBrowserSession} from './home.mjs';
import {audience, openDevice, fingerprint, protectedStore, transferHistory, unsealMessage} from './inbox-crypto.mjs';
import {outbox} from './inbox-outbox.mjs';
import {chatShell} from './inbox-shell.mjs';
import {chatAgents} from './inbox-tasks.mjs';
import {inboxApi,seen} from './inbox-directory.mjs';
import {mount} from './inbox-view.mjs';

const desktop = navigator.userAgent.includes('BelltowerDesktop/Messages');
function roomTarget() {
  const id = location.hash.slice(1);
  if (!id || id === 'new' || (desktop && id === 'resume') || /^settings(?:\/|$)/.test(id)) return '';
  return /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id) ? id : 'unavailable';
}
const messagesURL = () => '/connect/messages'+(roomTarget() ? '#'+roomTarget() : '');
const messages = {
  invalid:'Check the request and try again.',
  device_pending:'Approve this device from another messaging device.',
  missing_device:'A participant needs to open Messages on an approved device.',
  devices_changed:'The recipients changed. Review the conversation and compose a new message.',
  conflict:'This action conflicts with a previous request. Keep at least one approved device.',
  no_access:'This action is unavailable. Groups require accepted contacts between all members.',
  rate_limit:'Too many requests. Please wait before trying again.',
  unavailable:'Messages are temporarily unavailable. Reconnecting…',
};
const delay = ms => new Promise(resolve => setTimeout(resolve,ms));
const explain = e => messages[e.code] || (e instanceof TypeError ? 'Connection interrupted. Checking delivery…' : e.message);
function replacePage(...content) {
  if (desktop) {
    const back = document.createElement('a');
    back.href = '/connect/desktop/chats';
    back.textContent = '← Back to chats';
    content.push(back);
  }
  const page = document.createElement('section');
  page.className = 'account-notice';
  page.append(...content);
  document.body.replaceChildren(page);
}
function notice(text, label, url) {
  const banner = document.createElement('p');
  const link = document.createElement('a');
  link.href = url;
  link.textContent = label;
  banner.append(text+' ',link);
  replacePage(banner);
}

async function start() {
  const response = await fetch('/connect/desktop/account',{redirect:'error',cache:'no-store'});
  if (response.status === 401) {
    const room = roomTarget();
    return notice('Open your conversations.','Sign in with ORCID','/connect/login/messages'+(room ? '?room='+room : ''));
  }
  if (!response.ok) throw new Error('Could not open your OpenSci account.');
  const {subject, name, connection, hosts} = await response.json();
  const preload=desktop && location.hash === '#resume';
  const device = await openDevice(subject,null,preload);
  if (!device) return;
  const state = {subject,name,hosts,deviceId:device.id,devices:[],rooms:[],room:null,
    loading:true,online:true,messages:[],error:''};
  let stopped = false, cursor = 0, selected = roomTarget(), feed, serial = Promise.resolve();
  const cache = new Map(), presence = new Map();
  const valid = () => !stopped && sameBrowserSession(connection);
  const approved = () => state.devices.some(d => d.id === device.id && d.approved);
  const preloading=() => desktop && location.hash === '#resume';
  function stop() {
    if (stopped) return;
    stopped = true;
    feed?.abort();
    cache.clear();
    presence.clear();
    agents.close();
    shell.clear();
    view.clear();
    notice('Your OpenSci sign-in changed.','Reopen Messages',messagesURL());
  }
  function check() {
    if (!valid()) { stop(); throw new Error('Sign in again.'); }
  }
  function revoked() {
    if (!valid()) return stop();
    stop();
    const description = document.createElement('p');
    description.textContent = 'This messaging device was removed. Another approved device can approve this one and transfer history.';
    const button = document.createElement('button');
    button.textContent = 'Request access as a new device';
    button.onclick = async () => {
      if (!sameBrowserSession(connection)) return location.reload();
      button.disabled = true;
      try {
        await openDevice(subject,device.id);
        location.reload();
      } catch {
        description.textContent = 'Could not create a new messaging device. Check browser storage and try again.';
        button.disabled = false;
      }
    };
    replacePage(description,button);
  }
  const api = inboxApi({subject,connection},device,stop);
  const queue = outbox(device,api);
  const store = protectedStore(device);

  const agents=chatAgents({device,connection,rooms:()=>state.rooms,hosts:()=>state.hosts,check,api,queue,flush,draw,
    completed:room => shell.completed(room)});
  function draw() {
    if (!valid()) return stop();
    state.agent = agents.state(state.room?.id);
    state.otherAgents = agentsIn(state.room?.id);
    view.render({...state,connection,desktop});
    shell.update(state);
  }
  function agentsIn(id) {
    return presence.get(id)?.agents || [];
  }
  // The snapshot points to one encrypted marker per active device. Reading
  // older pages must never change the roster or give anyone task controls.
  const rosterKey = room => JSON.stringify([room.presence,room.recovery_revision]);
  async function readPresence(room,entries) {
    const key = rosterKey(room);
    if (presence.get(room.id)?.key === key) return;
    const agents = [];
    for (const seq of room.presence || []) {
      const m = entries.find(e=>e.seq===seq && e.status==='sent') ||
        (await readPage(room.id,seq-1,1)).entries[0];
      if (m?.presence === 'joined' && m.device !== device.id)
        agents.push({owner:m.author,host:m.host});
    }
    presence.set(room.id,{key,agents});
  }
  async function readPage(room, after, limit) {
    const page = await api('history',{room,after,limit});
    const entries = await Promise.all(page.messages.map(async row => {
      const {envelope,recovery_key,...message} = row;
      try {
        const content = await unsealMessage(device,envelope,{room,recovery_key,...message});
        const entry={...message,...content,status:'sent'};
        if (entry.agent) entry.source=await agents.source(room,entry);
        return entry;
      } catch {
        return {...message,text:'Unavailable on this device',status:'locked'};
      }
    }));
    if (entries.some((e,i) => e.seq !== after + i + 1) || (page.more && !entries.length))
      throw new Error('History is incomplete. Reopen Messages.');
    return {entries,more:page.more};
  }

  async function showRoom(older=false) {
    if (state.room?.id !== selected) {
      shell.leaveRoom();
      state.messages = [];
      state.more = false;
    }
    state.room = state.rooms.find(r => r.id === selected) ?? null;
    const room = state.room;
    state.unavailable = approved() && selected && !room ? 'This chat is closed or you don’t have access.' : '';
    if (!approved() || room?.state !== 'ready') { draw(); return; }
    await agents.restore(room.id);
    let entries = cache.get(room.id) || [];
    if (older && entries.length && entries[0].seq > 1) {
      const end = entries[0].seq - 1;
      let start = Math.max(0,end-50);
      const previous = [];
      while (start < end) {
        const page = await readPage(room.id,start);
        if (!page.entries.length) break;
        previous.push(...page.entries.filter(e => e.seq <= end));
        start = page.entries.at(-1).seq;
      }
      entries = previous.concat(entries);
    }
    let after = entries.at(-1)?.seq ?? Math.max(0,room.last-50);
    while (after < room.last) {
      const page = await readPage(room.id, after);
      if (!page.entries.length) throw new Error('History has changed. Reopen Messages.');
      entries = entries.concat(page.entries);
      after = entries.at(-1).seq;
    }
    cache.delete(room.id);
    cache.set(room.id,entries);
    // Keep the active scrollback and a small set of recently visited pages.
    if (cache.size > 8) cache.delete(cache.keys().next().value);
    await readPresence(room,entries);
    const pending = await queue.pending(room.id);
    if (state.room !== room) return;
    state.messages = entries.concat(pending.filter(p => !entries.some(e =>
      e.author === subject && e.operation === p.operation)).map(p => ({...p,detail:messages[p.reason]})));
    state.more = (entries[0]?.seq ?? 1)>1;
    if (!document.hidden && document.hasFocus() && document.getElementById('settings-page').hidden && !preloading())
      localStorage.setItem(seen(subject,room.id),String(after));
    draw();
    void reconcileHistory();
  }

  // Transfers advance the device's recovery revision, not the conversation
  // sequence. Retry only pages containing locked rows, outside the UI queue.
  const changedHistory = new Set();
  let reconciling = false;
  async function reconcileHistory() {
    if (reconciling || !changedHistory.has(selected)) return;
    reconciling = true;
    try {
      while (valid() && approved() && state.room?.id === selected && changedHistory.has(selected)) {
        const id = selected;
        const revision = state.room?.recovery_revision;
        const locked = new Map(cache.get(id)?.filter(e => e.status === 'locked').map(e => [e.seq,e]));
        for (const seq of locked.keys()) {
          const {entries} = await readPage(id,seq-1);
          if (!valid() || state.room?.id !== id || state.room.state !== 'ready') break;
          for (const entry of entries) {
            const row = locked.get(entry.seq);
            if (row && row.operation === entry.operation && entry.status === 'sent') Object.assign(row,entry);
            locked.delete(entry.seq);
          }
          draw();
        }
        if (state.room?.id === id && revision === state.room.recovery_revision) changedHistory.delete(id);
      }
    } catch {
      // A future authorized refresh retries any outstanding pages.
      if (valid()) { state.error = 'Some earlier messages could not be refreshed. Reopen Messages to retry.'; draw(); }
    } finally { reconciling = false; }
  }

  async function refresh() {
    // Authority and the change cursor come from one journal snapshot.
    const list = await api('list');
    const {devices} = list;
    check();
    state.devices = await Promise.all(devices.map(async d => ({...d,fingerprint:await fingerprint(d)})));
    if (!devices.some(d => d.id === device.id)) return revoked();
    const previous = new Map(state.rooms.map(r => [r.id,r.recovery_revision]));
    const rooms = approved() ? list.rooms : [];
    if (approved()) await view.restoreDrafts();
    check();
    for (const room of rooms) {
      if (room.state !== 'ready') continue;
      // A transfer changes readability without changing the room's last sequence.
      if (previous.get(room.id) === room.recovery_revision) continue;
      const entries = cache.get(room.id);
      if (!entries?.some(e => e.status === 'locked')) continue;
      changedHistory.add(room.id);
    }
    state.rooms = rooms;
    for (const [id,record] of presence) {
      if (!rooms.some(r=>r.id===id && r.state==='ready' && rosterKey(r)===record.key)) presence.delete(id);
    }
    for (const id of cache.keys()) {
      if (!state.rooms.some(r => r.id===id && r.state==='ready')) {
        changedHistory.delete(id);
        cache.delete(id);
      }
    }
    if (!state.online) state.error = '';
    state.online = true;
    state.loading = false;
    if (preloading()) { cursor=list.cursor; draw(); return; }
    if (!selected && approved()) {
      selected = state.rooms.find(r => r.state==='incoming')?.id ?? state.rooms.find(r => r.state==='ready')?.id;
      if (selected && !location.hash) history.replaceState(null,'','#'+selected);
    }
    await showRoom();
    cursor = list.cursor;
  }

  // Only one action applies data to this view at a time. The long poll itself
  // is never part of that chain, so it cannot hold up composition or sending.
  function serialize(f) {
    const task = serial.then(async () => { check(); return f(); });
    serial = task.catch(() => {});
    return task;
  }
  function action(f) {
    return (...args) => serialize(async () => {
      state.error = '';
      try { await f(...args); return true; }
      catch (error) {
        state.error = explain(error);
        if (error instanceof TypeError || error.name === 'TimeoutError' || error.code === 'unavailable') {
          state.online = false;
          // Retry recipient lookup or check the receipt even if a concurrent
          // long poll survived this request's transport failure.
          if (navigator.onLine) setTimeout(() => { if (!state.online) feed?.abort(); },1000);
        }
        draw();
        return false;
      }
    }).catch(() => false);
  }
  // Delivery has its own cross-tab lock. Waiting for a receipt must never
  // block the next local enqueue, changing conversations or signing out.
  async function flush(operation) {
    try { check(); await queue.flush(state.rooms,operation); }
    catch (error) {
      return action(async () => {
        if (state.room?.state === 'ready') await showRoom();
        throw error;
      })();
    }
    return action(refresh)();
  }
  function select(id) {
    if (id && location.hash !== '#'+id) history.pushState(null,'','#'+id);
    id = roomTarget();
    if (id === selected && state.room?.id === id) return;
    selected = id;
    // Hide the old composer immediately, even behind a queued refresh.
    state.room = null;
    state.messages = [];
    state.unavailable = '';
    draw();
    return action(async () => {
      if (id !== selected) return;
      if (!id || !state.rooms.some(r => r.id === id)) await refresh();
      else await showRoom();
    })();
  }
  function enter(id) {
    selected = id;
    if (location.hash !== '#'+id) history.pushState(null,'','#'+id);
    return refresh();
  }
  let hostRequest = 0;
  async function refreshHosts(signal=AbortSignal.timeout(10000)) {
    const request = ++hostRequest;
    const response = await fetch('/connect/desktop/account',{redirect:'error',cache:'no-store',signal});
    if (response.status === 401) return stop();
    if (!response.ok) throw new Error('Could not refresh hosts.');
    const next = await response.json();
    signal?.throwIfAborted();
    if (next.subject !== subject || next.connection !== connection) return stop();
    if (request !== hostRequest || !valid()) return;
    state.hosts = next.hosts;
    draw();
  }
  function requireDestination(room,people) {
    if (!approved()) throw new Error(messages.device_pending);
    if (room !== selected || room !== state.room?.id || state.room.state !== 'ready' ||
        (roomTarget() && roomTarget() !== room)) throw new Error('Reopen the conversation to send.');
    if (audience(state.room) !== people) throw new Error(messages.devices_changed);
  }
  // Retain the original operation through dismissal, reload and a lost
  // response. Two tabs choosing the same contacts share an unresolved intent.
  async function groupOperation(peers,completed) {
    return navigator.locks.request('opensci.groups.'+device.id,async () => {
      const pending = await store.read('groups') || {};
      const key = peers.join(',');
      if (completed) {
        if (pending[key] !== completed) return;
        delete pending[key];
      } else {
        if (pending[key]) return pending[key];
        pending[key] = crypto.randomUUID();
      }
      if (Object.keys(pending).length) await store.write('groups',pending);
      else await store.remove('groups');
      return pending[key];
    });
  }
  const view = mount(document,{
    newContact:action(async peer => enter((await api('request',{peer})).id)),
    createGroup:action(async peers => {
      const operation = await groupOperation(peers);
      let group;
      try { group = await api('group',{peers,operation}); }
      catch (error) {
        if (['invalid','no_access'].includes(error.code)) await groupOperation(peers,operation);
        throw error;
      }
      await enter(group.id);
      await groupOperation(peers,operation);
    }),
    membership:action(async (op,room) => { await api(op,{room}); await refresh(); }),
    device:action(async (op,id) => { await api(op,{id}); await refresh(); }),
    async transfer(target) {
      if (!valid() || state.transferring || !approved() ||
          !state.devices.some(d => d.approved && d.id === target.id && d.key === target.key)) return false;
      state.transferring = true;
      state.transferStatus = 'Preparing encrypted history…';
      state.error = '';
      draw();
      // Each batch is authorized independently. Keep the inbox available
      // while an older device works through a long history.
      try {
        const result = await transferHistory(device,target,state.rooms,api,({processed,total}) => {
          check();
          state.transferStatus = 'Transferring history · '+processed+' of '+total;
          draw();
        });
        state.transferStatus = 'History transferred to '+target.name+'.'+(result.skipped
          ? ' '+result.skipped+' unavailable on this device.' : '');
      } catch (error) {
        state.transferStatus = 'Transfer paused. Retry from this device to finish.';
        state.error = explain(error);
      } finally {
        state.transferring = false;
        if (valid()) draw();
      }
    },
    send:action(async (text,room,people,request) => {
      requireDestination(room,people);
      if (request) await agents.request(room,text,request);
      else {
        await queue.queue(state.room,text);
        if (navigator.onLine) void flush();
      }
      try { await showRoom(); }
      catch { state.error = 'Your message was queued. Reopen this chat to check delivery.'; draw(); }
    }),
    retry:flush,
    async cancel(operation) {
      try { check(); await agents.cancel(state.room.id,operation); }
      catch (error) { return action(() => { throw error; })(); }
      return action(() => showRoom())();
    },
    loadOlder:action(() => showRoom(true)),
    async refreshHosts() {
      try { await refreshHosts(); }
      catch {
        if (valid()) { state.error = 'Could not refresh hosts. Try again.'; draw(); }
        return false;
      }
    },
    manageKeys:() => shell.openKeys(),
    agentOptions:agents.options,
    hostRevision:agents.hostRevision,
    addAgent:action(async (room,config) => {
      requireDestination(room,config.audience);
      await agents.configure(room,config);
      await showRoom();
    }),
    removeAgent:action(async (room,expected,revision) => {
      if (room !== state.room?.id) throw new Error('Reopen the conversation.');
      await agents.remove(room,expected,revision);
      await showRoom();
    }),
    stopAgent:agents.stop,
    approveAgent:agents.approve,
    answerAgent:agents.answer,
    logout:action(async () => {
      const result = await fetch('/connect/logout',{method:'POST',redirect:'error'});
      if (result.ok || result.status===401) { stop(); location.assign(desktop ? '/connect/logout' : '/connect/account'); }
      else throw new Error('Could not sign out.');
    }),
  },protectedStore(device,sessionStorage));
  const shell = chatShell({desktop,subject,name,view,select,agents,refreshHosts,
    agentCount:id => presence.has(id) ? Number(Boolean(agents.state(id))) + agentsIn(id).length : undefined});
  draw();
  window.addEventListener('pagehide', stop);
  window.addEventListener('pageshow', e => { if (e.persisted) location.reload(); });
  for (const type of ['focus','online','offline','storage','visibilitychange']) {
    (type==='visibilitychange' ? document : window).addEventListener(type,event => {
      if (!valid()) return stop();
      if (type==='storage' && !event.key?.startsWith(queue.prefix)) {
        if (event.key?.startsWith(seen(subject,''))) draw();
        else if (approved()) void action(() => agents.changed(event.key,selected))();
        return;
      }
      if (type==='offline') { state.online=false; draw(); }
      if (!document.hidden && feed) feed.abort();
    });
  }
  let registered = preload, backoff = 500;
  while (valid()) {
    try {
      await serialize(async () => {
        if (!registered) {
          await api('register',{device:{id:device.id,name:device.name,key:device.key}});
          registered = true;
        }
        await refresh();
        if (approved() && queue.hasPending()) void flush();
      });
      // Host discovery can be slow or unavailable while the account service
      // is healthy. Never hold the inbox or a human send behind this lookup.
      if (valid() && state.agent) void refreshHosts().catch(() => {});
      backoff=500;
      while (valid()) {
        const after = cursor;
        feed = new AbortController();
        const change = await api('changes',{after},
          AbortSignal.any([feed.signal,AbortSignal.timeout(35000)]));
        if (change.revoked) return revoked();
        if (change.cursor !== cursor) await serialize(refresh);
      }
    } catch (error) {
      if (!valid()) return stop();
      if (!registered && error.code==='conflict') return revoked();
      if (error.name==='AbortError') continue;
      state.loading = false;
      state.online = false;
      state.error = explain(error);
      draw();
      await delay(backoff);
      backoff = Math.min(15000,backoff*2);
    }
  }
  stop();
}

start().catch(error => {
  console.error('Could not open chats',error.name);
  notice('Could not open chats on this device.','Retry',messagesURL());
});
