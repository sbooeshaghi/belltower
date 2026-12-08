const spaceId = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;

// The host decides membership. Keep the invitation until it confirms the result,
// including when a disconnect lost the response to a successful redemption.
export async function openInvitation(request, [token, space], {enter, offer, invalid}) {
  if (!/^[a-zA-Z0-9_-]{43}$/.test(token) || !spaceId.test(space)) return invalid();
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
