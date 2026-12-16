// A badge means the conversation has an incoming message after its read position.
// Only sequence numbers are persisted. Each chat has its own key so two tabs can
// mark different conversations read without overwriting one another.
export function messageNotices(prefix, storage, render, directPrefix = prefix) {
  let heads = new Map(), unread = new Set(), notice = null, previous = '', loaded = false;
  const memory = new Map();
  const storageKey = key => (key.startsWith('dm/') || key === 'dm-started' ? directPrefix : prefix) + key;
  function value(key) {
    const known = memory.get(key) || 0;
    try { return Math.max(known, Number(storage?.getItem(storageKey(key))) || 0); }
    catch { return known; }
  }
  function remember(key, seq) {
    if (seq <= value(key)) return;
    memory.set(key, seq);
    try { storage?.setItem(storageKey(key), String(seq)); } catch {}
  }
  function refresh() {
    unread = new Set([...heads].filter(([key, seq]) => seq > value(key)).map(([key]) => key));
    if (!unread.has(notice)) notice = null;
    const signature = JSON.stringify([[...unread].sort(), notice, heads.get(notice)]);
    if (signature !== previous) {
      previous = signature;
      render(unread, notice);
    }
  }
  function read(key, through) {
    if (key && Number.isSafeInteger(through) && through > 0) {
      remember(key, through);
      if (unread.has(key)) refresh();
    }
  }
  function update(listing, visible) {
    if (!listing.incoming && !listing.direct_incoming) return;
    const next = new Map();
    for (const [kind, incoming] of [['chat', listing.incoming], ['dm', listing.direct_incoming || {}]]) {
      if (!incoming) {
        for (const [key, seq] of heads) if (key.startsWith(kind+'/')) next.set(key,seq);
        continue;
      }
      for (const [id, seq] of Object.entries(incoming)) {
        if (Number.isSafeInteger(seq) && seq > 0) next.set(kind+'/'+id, seq);
      }
      const start = kind === 'dm' && directPrefix !== prefix ? 'dm-started' : 'started';
      if (!value(start)) {
        for (const [key, seq] of next) if (key.startsWith(kind+'/')) remember(key, seq);
      }
    }
    if (listing.incoming) remember('started', 1);
    if (listing.direct_incoming && directPrefix !== prefix) remember('dm-started', 1);
    if (visible) read(visible.key, visible.through);
    let newest = 0;
    for (const [key, seq] of next) {
      if (loaded && seq > (heads.get(key) || 0) && seq > value(key) && seq > newest) {
        notice = key; newest = seq;
      }
    }
    loaded = true;
    heads = next;
    refresh();
  }
  return {update, read, refresh, isUnread:key => unread.has(key), dismiss() { notice = null; refresh(); }};
}

export function markUnread(button, unread) {
  button.toggleAttribute('data-unread', Boolean(unread));
  if (unread) button.setAttribute('aria-description','Unread messages');
  else button.removeAttribute('aria-description');
}
