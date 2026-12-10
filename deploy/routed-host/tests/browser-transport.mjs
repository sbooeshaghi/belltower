// Runs in an isolated Chromium profile against the real router and a test workspace.
import {workspaceFetch} from '/connect/transport.mjs';

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function rejects(action, message) {
  try { await action(); } catch { return; }
  throw new Error(message);
}

async function run() {
  const {pin, other, marker} = await (await fetch('/fixture')).json();
  async function certificate(id) {
    const peer = await fetch('/connect/hosts/' + id);
    check(peer.ok, 'The test workspace did not register');
    return (await peer.json()).certificate;
  }
  const cert = await certificate(pin);
  await rejects(() => workspaceFetch(other, cert), 'Accepted the wrong invitation fingerprint');
  const wrongPeer = await workspaceFetch(other, await certificate(other));
  await rejects(() => wrongPeer('/identity'), 'Accepted a different TLS peer at the relay');

  const request = await workspaceFetch(pin, cert);
  const response = await request('/stream', {
    method: 'POST', body: marker,
    headers: {'Content-Type': 'text/plain', Authorization: 'ignored', Cookie: 'ignored=yes'}
  });
  check(response.status === 200 && response.headers.get('content-type') === 'text/event-stream',
    'Unexpected stream response');
  check(!response.headers.has('set-cookie'), 'Exposed the workspace cookie to the page');
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let text = '';
  while (!text.includes('\n\n')) {
    const {done, value} = await reader.read();
    check(!done, 'Stream ended before the first event');
    text += decoder.decode(value, {stream: true});
  }
  check(text === 'data: first\n\n', 'First event did not arrive by itself');
  await fetch('/first', {method: 'POST'});
  for (;;) {
    const {done, value} = await reader.read();
    if (done) break;
    text += decoder.decode(value, {stream: true});
  }
  check(text === 'data: first\n\ndata: ' + marker + '\n\n', 'Lost the final stream event');
  check(await (await request('/private/identity')).text() === 'yes', 'Lost the private session cookie');
  check(await (await request('/identity')).text() === 'no', 'Sent the cookie outside its path');
  const independent = await workspaceFetch(pin, cert);
  check(await (await independent('/private/identity')).text() === 'no', 'Shared cookies between clients');
  const redirect = await request('/redirect');
  check(redirect.status === 302 && redirect.headers.get('location') === '/identity', 'Followed a workspace redirect');
  await redirect.body.cancel();

  const abort = new AbortController();
  const pending = (await request('/wait', {signal: abort.signal})).body.getReader();
  check(!(await pending.read()).done, 'Missing the first frame before cancellation');
  const read = pending.read();
  abort.abort();
  await rejects(() => read, 'A cancelled stream kept reading');
  await rejects(() => request('/stream', {method:'POST', signal:abort.signal}), 'Sent an aborted request');
  check(await (await request('/private/identity')).text() === 'yes', 'Failed to reconnect after cancellation');
}

run().then(() => fetch('/result', {method:'POST', body:'ok'}))
  .catch(error => fetch('/result', {method:'POST', body:String(error)}));
