// A badge means the conversation has an incoming message after its read position.
// Only sequence numbers are persisted. Each chat has its own key so two tabs can
// mark different conversations read without overwriting one another.
export function messageNotices(prefix, storage, render, directPrefix = prefix) {
  let heads = new Map(), unread = new Set(), notice = null, previous = '';
  // A directory-only listing can precede the first full chat snapshot.
  // Keep separate baselines and never announce a replayed head.
  const loaded = new Set(), observed = new Map();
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
    if (notice && (!unread.has(notice.key) || heads.get(notice.key) !== notice.seq)) notice = null;
    const signature = JSON.stringify([[...unread].sort(), notice]);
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
  // An isolated host may show only the DM directory before the first send.
  // A newly created chat has an empty baseline even before its first poll.
  function created(id) {
    const key = 'chat/'+id;
    if (!observed.has(key)) observed.set(key, 0);
  }
  function update(listing, visible) {
    if (!listing.incoming && !listing.direct_incoming) return;
    if (visible) read(visible.key, visible.through);
    const next = new Map();
    // Sequence numbers are local to a journal. Coalesce a burst into one
    // announcement, keeping the completion signal and every unread badge.
    let announcement;
    for (const [kind, incoming] of [['chat', listing.incoming], ['dm', listing.direct_incoming || {}]]) {
      if (!incoming) {
        for (const [key, seq] of heads) if (key.startsWith(kind+'/')) next.set(key,seq);
        continue;
      }
      const start = kind === 'dm' && directPrefix !== prefix ? 'dm-started' : 'started';
      const baseline = !value(start);
      for (const [id, seq] of Object.entries(incoming)) {
        if (!Number.isSafeInteger(seq) || seq <= 0) continue;
        const key = kind+'/'+id;
        next.set(key, seq);
        const known = loaded.has(kind) || observed.has(key);
        if (baseline && !known) remember(key, seq);
        if (seq <= (observed.get(key) || 0)) continue;
        observed.set(key, seq);
        if (known && seq > value(key) && announcement?.source !== 'agent') {
          const agent = kind === 'chat' && listing.agent_replies?.[id] === seq;
          announcement = {key, seq, source:agent ? 'agent' : 'human'};
        }
      }
      loaded.add(kind);
    }
    if (listing.incoming) remember('started', 1);
    if (listing.direct_incoming && directPrefix !== prefix) remember('dm-started', 1);
    if (announcement) notice = announcement;
    heads = next;
    refresh();
  }
  return {created, update, read, refresh, isUnread:key => unread.has(key), dismiss() { notice = null; refresh(); }};
}

export function markUnread(button, unread) {
  button.toggleAttribute('data-unread', Boolean(unread));
  if (unread) button.setAttribute('aria-description','Unread messages');
  else button.removeAttribute('aria-description');
}
