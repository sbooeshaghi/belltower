import initialize, {WorkspaceTransport} from './workspace-tls.js';

// Adapt the host's encrypted HTTP stream to the same fetch interface used locally.
export async function workspaceFetch(pin, certificate) {
  await initialize();
  const transport = new WorkspaceTransport(pin, certificate);
  return async (path, options = {}) => {
    const signal = options.signal ?? new AbortController().signal;
    signal.throwIfAborted();
    const value = options.body;
    if (value instanceof Blob && value.size > 32 * 1024 * 1024) {
      throw new RangeError('Workspace request exceeds 32 MiB.');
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
