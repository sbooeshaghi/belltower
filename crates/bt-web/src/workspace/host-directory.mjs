import {routerSubject, workspacePath} from './live.mjs';

export async function ownedHosts() {
  if (!routerSubject || !/^\/connect\/[a-f0-9]{64}\/workspace$/.test(workspacePath)) return [];
  const response = await fetch('/connect/desktop/account',{cache:'no-store',redirect:'error'});
  if (!response.ok) throw new Error('Sign in to OpenSci to see your hosts.');
  const account = await response.json();
  if (account.subject !== routerSubject) throw new Error('Your OpenSci account changed. Reopen this workspace.');
  return (account.hosts || []).filter(host => /^[a-f0-9]{64}$/.test(host.pin) && typeof host.name === 'string')
    .map(host => ({name:host.name, route:'/connect/'+host.pin+'/workspace', online:host.online === true}));
}
