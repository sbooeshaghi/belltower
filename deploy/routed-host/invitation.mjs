const spaceId = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;

// Store only the destination. The one-use invitation has its own handoff.
export function chatReturnPath(search, hash) {
  const query = new URLSearchParams(search), allowed = new URLSearchParams();
  for (const key of ['space','task']) {
    const value = query.get(key);
    if (spaceId.test(value || '')) allowed.set(key,value);
  }
  let fragment = '';
  if (hash === '#new-chat') fragment = hash;
  else if (hash.startsWith('#dm/')) {
    try {
      const peer = decodeURIComponent(hash.slice(4));
      if (peer && peer.length <= 256) fragment = '#dm/'+encodeURIComponent(peer);
    } catch {}
  }
  return (allowed.size ? '?'+allowed : '')+fragment;
}

function validInvitation([token, space]) {
  return /^[a-zA-Z0-9_-]{43}$/.test(token) && spaceId.test(space);
}

function reloadForWorkspaceLink(event) {
  const {location} = event.currentTarget;
  const fragment = new URLSearchParams(location.hash.slice(1));
  if (fragment.has('invite') || fragment.has('share')) location.reload();
}

// A bare route is also the ORCID return address. Its tab already holds the destination.
export async function prepareWorkspaceLink(tab, {inviteKey, returnKey, shareKey}, chooseClient) {
  // WebKit can deliver a second link to this document by changing only its fragment.
  tab.addEventListener('hashchange', reloadForWorkspaceLink);
  const {location, sessionStorage, history} = tab;
  if (!location.search && !location.hash) return 'workspace';
  sessionStorage.removeItem(returnKey);
  sessionStorage.removeItem(inviteKey);
  if (shareKey) sessionStorage.removeItem(shareKey);
  const fragment = new URLSearchParams(location.hash.slice(1));
  if (shareKey && fragment.has('share')) {
    const intent = [fragment.get('share'), fragment.get('space')];
    history.replaceState(null, '', location.pathname);
    if (!validInvitation(intent)) return 'invalid';
    sessionStorage.setItem(shareKey, JSON.stringify(intent));
    return 'share';
  }
  if (!fragment.has('invite')) return 'workspace';
  const invite = fragment.get('invite'), space = fragment.get('space');
  if (!validInvitation([invite, space])) {
    history.replaceState(null, '', location.pathname);
    return 'invalid';
  }
  if (!/\bBelltowerDesktop\/\d/.test(tab.navigator.userAgent)) {
    const handoff = new URLSearchParams({invite, space});
    await chooseClient('belltower://' + location.host + location.pathname + '#' + handoff);
  }
  sessionStorage.setItem(inviteKey, JSON.stringify([invite, space]));
  history.replaceState(null, '', location.pathname);
  return 'invitation';
}

// The host decides membership. Keep the invitation until it confirms the result,
// including when a disconnect lost the response to a successful redemption.
export async function openInvitation(request, [token, space], {enter, offer, invalid}) {
  if (!validInvitation([token, space])) return invalid();
  const membership = await request('/api/workspace?space=' + space);
  await membership.body?.cancel();
  if (membership.ok) return enter(space);
  if (membership.status !== 404) throw hostError(membership);

  offer(async () => {
    const response = await request('/join/' + token, {method:'POST'});
    await response.body?.cancel();
    if (response.status === 400) return invalid();
    if (response.status !== 303) throw hostError(response);
    const destination = response.headers.get('Location') || '';
    const joined = new URLSearchParams(destination.split('?')[1]).get('space');
    if (!spaceId.test(joined)) throw new Error('The host did not confirm which workspace you joined.');
    return enter(joined);
  });
}

function hostError(response) {
  if (response.status === 401 || response.status === 200)
    return new Error('Reconnect to sign in to this workspace again.');
  return new Error('The workspace host could not confirm access (HTTP ' + response.status + ').');
}
