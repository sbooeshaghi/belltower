import {sameBrowserSession} from './home.mjs';
import {openDevice} from './inbox-crypto.mjs';

export function inboxApi({subject,connection}, device, expired) {
  return async (op,args={},signal) => {
    function check() {
      if (sameBrowserSession(connection)) return;
      expired();
      throw new Error('Sign in again.');
    }
    check();
    const response = await fetch('/connect/inbox',{method:'POST',redirect:'error',cache:'no-store',
      headers:{'Content-Type':'application/json','X-OpenSci-Account':subject,'X-OpenSci-Connection':connection,
        'X-OpenSci-Device':device.id,'X-OpenSci-Device-Secret':device.secret},
      signal:signal ?? AbortSignal.timeout(15000),body:JSON.stringify({...args,op})});
    if (response.status === 401) { expired(); throw new Error('Sign in again.'); }
    check();
    if (!response.ok) {
      const {code} = await response.json().catch(() => ({}));
      throw Object.assign(new Error(), {code:code || 'unavailable'});
    }
    return response.json();
  };
}

export const seen = (subject,id) => 'opensci.seen.'+subject+'.'+id;

export function roomName(people,group) {
  const names=people.map(p => p.name || p.subject);
  if (!names.length) return group ? 'Group chat' : 'Saved messages';
  return group && names.length===1 ? names[0]+' · Group' : names.join(', ');
}

export function roomCatalog(rooms, subject, agentCount) {
  return rooms.filter(r => r.state !== 'blocked').map(({id,people,group,state,last,updated}) => {
    const self = !group && people.length === 1;
    const title = roomName(people.filter(p => p.subject !== subject),group);
    return {id,title,updated,self,humanCount:people.length,agentCount:agentCount?.(id),
      unread:state==='incoming' || state==='ready' && last > Number(localStorage.getItem(seen(subject,id)) || 0)};
  });
}

// Hosted pages need only the directory. Browsing a host must never register a
// messaging device, fetch private messages, or copy their contents to recents.
export function accountDirectory(account) {
  const {subject,connection} = account;
  async function watch(draw) {
    const device = await openDevice(subject,null,true);
    if (!device) return;
    let active = true;
    const stop = () => { active=false; draw([]); };
    const api = inboxApi(account,device,stop);
    const abort = new AbortController();
    window.addEventListener('pagehide',() => abort.abort(),{once:true});
    while (active && !abort.signal.aborted && sameBrowserSession(connection)) {
      try {
        const {rooms,cursor,devices} = await api('list');
        if (!devices.some(d => d.id === device.id && d.approved)) return stop();
        draw(roomCatalog(rooms,subject));
        while (active && !abort.signal.aborted) {
          const change = await api('changes',{after:cursor},AbortSignal.any([abort.signal,AbortSignal.timeout(35000)]));
          if (change.revoked) return stop();
          if (change.cursor !== cursor) break;
        }
      } catch {
        if (!active || abort.signal.aborted) return;
        await new Promise(resolve => setTimeout(resolve,3000));
      }
    }
    if (!sameBrowserSession(connection)) stop();
  }
  return {
    open:id => location.assign('/connect/messages#'+(id || 'new')),
    watch:draw => watch(draw).catch(() => draw([])),
  };
}
