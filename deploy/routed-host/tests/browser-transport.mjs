// Runs in an isolated Chromium or Mac WebKit session against the router and a test workspace.
import {openWorkspaceSession, workspaceFetch} from '/connect/transport.mjs';
import {WorkspaceResponse} from '/connect/workspace-tls.js';

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function rejects(action, message) {
  try { await action(); } catch { return; }
  throw new Error(message);
}

async function checkBufferedAbort(request) {
  const originalRead = WorkspaceResponse.prototype.read;
  let observed;
  const prefetched = new Promise(resolve => { observed = resolve; });
  WorkspaceResponse.prototype.read = async function() {
    const chunk = await originalRead.call(this);
    if (chunk !== null) observed();
    return chunk;
  };
  try {
    const abort = new AbortController();
    const response = await request('/wait', {signal: abort.signal});
    await prefetched;
    // Let the adapter enqueue the observed chunk before the application takes a reader.
    await new Promise(resolve => setTimeout(resolve, 0));
    abort.abort();
    const error = await response.body.getReader().read().then(() => null, error => error);
    check(error === abort.signal.reason, 'Aborting delivered prefetched workspace data');
  } finally {
    WorkspaceResponse.prototype.read = originalRead;
  }
}

async function checkUploadTimeout(request) {
  // Keep real WS writes and TLS; simulate a slow browser send queue and shorten the
  // two-minute deadline. The queue drains for three deadlines during a single POST.
  const originalTimer = globalThis.setTimeout;
  const originalSend = WebSocket.prototype.send;
  const buffered = Object.getOwnPropertyDescriptor(WebSocket.prototype, 'bufferedAmount');
  const deadline = 350;
  let began;
  globalThis.setTimeout = (callback, ms, ...args) =>
    originalTimer(callback, ms === 120_000 ? deadline : ms, ...args);
  WebSocket.prototype.send = function(data) {
    originalSend.call(this, data);
    if (began === undefined && data.byteLength >= 8192) began = performance.now();
  };
  Object.defineProperty(WebSocket.prototype, 'bufferedAmount', {...buffered, get() {
    const remaining = began === undefined ? 0 : Math.max(0, 3 * deadline - (performance.now() - began));
    return buffered.get.call(this) + Math.ceil(remaining * 1024);
  }});
  try {
    const body = new Uint8Array(512 * 1024);
    check(await (await request('/upload', {method:'POST', body})).text() === String(body.length),
      'Interrupted a progressing upload');
    check(performance.now() - began >= deadline, 'Upload did not exercise the idle deadline');
    const error = await request('/stalled').then(() => null, error => error);
    check(error?.message === 'Timed out waiting for the workspace.', 'Stalled response headers did not time out');
  } finally {
    WebSocket.prototype.send = originalSend;
    Object.defineProperty(WebSocket.prototype, 'bufferedAmount', buffered);
    globalThis.setTimeout = originalTimer;
  }
}

async function run() {
  const {pin, other, marker} = await (await fetch('/fixture')).json();
  async function hostInfo(id) {
    const peer = await fetch('/connect/hosts/' + id);
    check(peer.ok, 'The test workspace did not register');
    return peer.json();
  }
  const host = await hostInfo(pin);
  await rejects(() => workspaceFetch(other, host), 'Accepted the wrong invitation fingerprint');
  const wrongPeer = await hostInfo(other);
  await rejects(() => workspaceFetch(other, wrongPeer), 'Accepted a different TLS peer at the relay');

  const {request, account} = await openWorkspaceSession(pin, host);
  check(account.subject, 'Missing signed-in account after the secure connection');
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
  const independent = await workspaceFetch(pin, host);
  check(await (await independent('/private/identity')).text() === 'no', 'Shared cookies between clients');
  const preview = await request('/preview');
  const connection = await preview.text();
  for (let i = 0; i < 2; i++) {
    const unchanged = await request('/preview', {headers:{'If-None-Match':preview.headers.get('etag')}});
    check(unchanged.status === 304 && unchanged.body === null, 'Invalid conditional response');
  }
  check(await (await request('/preview')).text() === connection, 'Discarded the healthy connection after a 304');
  check(await (await request('/disconnect')).text() === 'GET', 'Read failed on a stale pooled connection');
  await rejects(() => request('/disconnect', {method:'POST'}), 'Replayed a POST after losing its reply');
  await checkBufferedAbort(request);
  await (await request('/identity')).text(); // Start the upload test on a warm connection.
  await checkUploadTimeout(request);

  const download = (await request('/download')).body.getReader();
  let bytes = 0;
  for (;;) {
    const {value, done} = await download.read();
    if (done) break;
    check(value[0] === 102 && value[value.length - 1] === 102, 'Unexpected file contents');
    bytes += value.length;
  }
  check(bytes === 36 * 1024 * 1024, 'Truncated a file larger than the receive buffer');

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
