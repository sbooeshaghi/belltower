import initialize, {WorkspaceTransport} from './workspace-tls.js';

// Compile the public TLS module once, independently of any user's session.
await initialize();

function base64url(bytes) {
  return btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

async function sessionGrant(pin) {
  const verifier = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const challenge = base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
  const grant = await fetch('/connect/grant/' + pin, {method:'POST', body:new URLSearchParams({challenge}), redirect:'error'});
  if (!grant.ok) throw new Error('Your sign-in expired.');
  const {code} = await grant.json();
  return {code, verifier};
}

export async function openWorkspaceSession(pin, peer) {
  const [request, {code, verifier}] = await Promise.all([workspaceFetch(pin, peer), sessionGrant(pin)]);
  const session = await request('/routed/session', {method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({code, verifier})});
  if (!session.ok) throw new Error('The host could not verify this sign-in.');
  return {request, account:await session.json()};
}

// Adapt the host's encrypted HTTP stream to the same fetch interface used locally.
export async function workspaceFetch(pin, {certificate, connection}) {
  const transport = new WorkspaceTransport(pin, certificate, connection);
  await transport.preconnect();
  return async (path, options = {}) => {
    const signal = options.signal ?? new AbortController().signal;
    signal.throwIfAborted();
    const value = options.body;
    if (value instanceof Blob && value.size > 32 * 1024 * 1024) {
      throw new RangeError('Host request exceeds 32 MiB.');
    }
    const body = value instanceof Blob ? new Uint8Array(await value.arrayBuffer())
      : value instanceof Uint8Array ? value : new TextEncoder().encode(value ?? '');
    let result;
    try {
      result = await transport.request(options.method || 'GET', path, new Headers(options.headers), body, signal);
    } catch (error) {
      signal.throwIfAborted();
      throw error;
    }
    const init = {status: result.status, headers: result.headers};
    if ([204, 205, 304].includes(init.status)) {
      result.close();
      return new Response(null, init);
    }
    let abort;
    let closed = false;
    function finish() {
      if (closed) return;
      closed = true;
      signal.removeEventListener('abort', abort);
      result.close();
    }
    return new Response(new ReadableStream({
      start(controller) {
        abort = () => {
          controller.error(signal.reason);
          finish();
        };
        if (signal.aborted) abort();
        else signal.addEventListener('abort', abort);
      },
      async pull(controller) {
        try {
          const data = await result.read();
          if (closed) return;
          if (data === null) { finish(); controller.close(); }
          else controller.enqueue(data);
        } catch (error) {
          if (closed) return;
          finish();
          controller.error(error);
        }
      },
      cancel: finish
    }), init);
  };
}
