import {$, button} from './dom.mjs';

export function sessionChat(live, id) {
  const path = '/sessions/' + encodeURIComponent(id) + '/chat';
  const evidence = new Map();
  return {
    window(through, signal) {
      const query = through == null ? '' : '?' + new URLSearchParams({through});
      return live.json(path + '/window' + query, undefined, signal);
    },
    async search(q, before, signal) {
      do {
        const query = new URLSearchParams({q});
        if (before != null) query.set('before', before);
        const page = await live.json(path + '/search?' + query, undefined, signal);
        if (page.older != null && before != null && page.older >= before)
          throw new Error('The search cursor did not advance.');
        if (page.results.length || page.older == null) return page;
        before = page.older;
      } while (!signal?.aborted);
      signal.throwIfAborted();
    },
    event(id) {
      if (!evidence.has(id)) {
        evidence.set(id, live.json(path + '/events/' + encodeURIComponent(id)).catch(error => {
          evidence.delete(id);
          throw error;
        }));
      }
      return evidence.get(id);
    }
  };
}

// Every page may carry context from other pages. A streamed or hydrated
// envelope supersedes a projected copy of the same journal event.
export function mergeChatEvents(...groups) {
  const events = new Map();
  for (const group of groups) {
    for (const event of group) {
      const previous = events.get(event.event_id);
      if (!previous || Object.hasOwn(previous, 'deferred')) events.set(event.event_id, event);
    }
  }
  return Array.from(events.values()).sort((a, b) => a.seq_id - b.seq_id);
}

// A final allowed answer can succeed while the next queued message waits
// for a higher limit. Ordinary Stop drops work and never offers a replay.
function queueIdle(finish) {
  return finish?.status === 'failed' || finish?.status === 'completed'
    || (finish?.status === 'cancelled' && finish.finish_reason === 'BudgetExhausted');
}

// Live events invalidate a previous action. Only the latest host window can
// identify the pending FIFO head, which may predate every loaded history page.
export function queueNeedsRefresh(view, event) {
  const p = event.payload;
  if (event.seq_id < (view.queueRevision ?? 0) ||
      !(p.SessionQueuedMessageEnqueued || p.SessionQueuedMessageResolved || p.TurnStarted || p.TurnFinished)) return false;
  view.queueRevision = event.seq_id;
  view.queueHead = null;
  if (p.TurnStarted || p.TurnFinished) view.queueIdle = queueIdle(p.TurnFinished);
  if (p.SessionQueuedMessageEnqueued) view.queuePending = true;
  // Dispatch commits the next turn in the same transaction as resolution.
  if (p.SessionQueuedMessageResolved?.outcome === 'Dispatched') return false;
  return Boolean(view.queueIdle && (view.queuePending || p.TurnFinished?.status === 'failed'));
}

export function applyQueueWindow(view, page) {
  if (page.cursor < (view.queueRevision ?? 0)) return false;
  view.queueRevision = page.cursor;
  const events = mergeChatEvents(page.context, page.events);
  const boundary = events.findLast(e => e.payload.TurnStarted || e.payload.TurnFinished);
  view.queueIdle = queueIdle(boundary?.payload.TurnFinished);
  view.queuePending = Boolean(page.pending_queue_event_id);
  const head = view.queueIdle ? page.pending_queue_event_id ?? null : null;
  const changed = view.queueHead !== head;
  view.queueHead = head;
  const anchor = head && events.find(e => e.event_id === head && e.payload.SessionQueuedMessageEnqueued);
  if (!anchor || anchor.seq_id > view.cursor || view.eventIds.has(head)) return changed;
  view.events = mergeChatEvents([anchor], view.events);
  view.eventIds.add(head);
  return true;
}

export async function refreshQueueAnchor(view) {
  return applyQueueWindow(view, await view.chat.window(null));
}

export function queueRetryButton(block, {live, mode}, view, onError) {
  // Sending a queued message only needs chat control, even on a host without files.
  if (!block.canDispatch || !live || mode.hosted?.text_only) return null;
  const {session_id, event_id} = block.event;
  const available = () => !view.searchContext && !view.activeTurn && view.queueHead === event_id;
  if (!available()) return null;
  const send = button('Send queued message', async () => {
    // Another client or the normal post-turn dispatch may win. Submit only
    // this exact enqueue and wait for its committed resolution on success.
    if (!available() || view.dispatching === event_id) return;
    view.dispatching = event_id;
    send.disabled = true;
    try { await live.json(`/sessions/${session_id}/queue/${event_id}/dispatch`, {}); }
    catch (error) {
      if (view.dispatching === event_id) view.dispatching = null;
      if (available()) { send.disabled = false; onError(error.message); }
    }
  }, 'jump');
  return send;
}

export function snapshotPartial(partial, call) {
  if (!partial) return null;
  const {event, llm_call_ordinal:ordinal, text, reasoning, summary, truncated} = partial;
  const model = call?.turn === event.turn_id && call.ordinal === ordinal ? call.model : undefined;
  const omittedAfter = truncated ? {text:text.length, reasoning:reasoning.length, summary:summary.length} : {};
  return {event, ordinal, text, reasoning, summary, omittedAfter, model, role:'Assistant', type:'message'};
}

// A group can be restored open synchronously, or opened later by the user.
export function materializeOnOpen(details, render) {
  let shown = false;
  function show() {
    if (shown || !details.open) return;
    shown = true;
    details.removeEventListener('toggle', show);
    render();
  }
  details.addEventListener('toggle', show);
  return show;
}

// A search result can open a separate history window while the live one keeps
// receiving events. Reset closes that history window and cancels its requests.
export function bindChatSearch(locate, restore) {
  const panel = $('search-results');
  const matches = $('matches');
  const controls = [$('previous-match'), $('next-match')];
  let state, timer;

  function draw() {
    panel.hidden = !state;
    const focused = panel.contains(document.activeElement) && document.activeElement.dataset.event;
    const results = (state?.results || []).map(result => {
      const hit = button(result.snippet, () => select(result), 'search-hit');
      hit.dataset.event = result.event_id;
      if (state.current === result.event_id) hit.setAttribute('aria-current', 'true');
      return hit;
    });
    panel.replaceChildren(...results);
    if (state?.older != null || state?.lookupError) {
      const more = button(state.lookupError ? 'Retry search' : 'Earlier results', () => request(state), 'text-button');
      more.disabled = state.loading;
      panel.append(more);
    }
    if (focused) results.find(hit => hit.dataset.event === focused)?.focus({preventScroll:true});
    const total = results.length;
    const active = total ? state.results.findIndex(row => row.event_id === state.current) + 1 : 0;
    const count = total + (state?.older != null ? '+ matches' : total === 1 ? ' match' : ' matches');
    matches.textContent = !state ? '' : state.error || state.lookupError || (state.locating ? 'Opening match…' :
      state.loading ? 'Searching…' : !total ? 'No matches' : active ? active + ' of ' + total : count);
    for (const item of controls) {
      item.hidden = !state;
      item.disabled = !total;
    }
  }

  function reset() {
    clearTimeout(timer);
    state?.controller.abort();
    state?.jump?.abort();
    const view = state?.view;
    state = null;
    draw();
    if (view?.searchFocus || view?.searchContext) {
      const wasHistorical = Boolean(view.searchContext);
      view.searchFocus = null;
      view.searchContext = null;
      restore(view, wasHistorical);
    }
  }

  async function request(search) {
    if (search !== state || search.loading) return;
    search.loading = true;
    search.lookupError = '';
    draw();
    try {
      const page = await search.view.chat.search(search.query, search.older, search.controller.signal);
      if (search !== state) return;
      for (const row of page.results) {
        if (!search.eventIds.has(row.event_id)) {
          search.eventIds.add(row.event_id);
          search.results.push(row);
        }
      }
      search.older = page.older;
    } catch (error) { search.lookupError = error.message; }
    finally {
      search.loading = false;
      if (search === state) draw();
    }
  }

  async function select(result) {
    const search = state;
    if (!search) return;
    search.jump?.abort();
    const controller = new AbortController();
    search.jump = controller;
    search.current = result.event_id;
    search.locating = true;
    search.error = '';
    draw();
    try { await locate(search.view, result, controller.signal); }
    catch (error) { if (!controller.signal.aborted) search.error = error.message; }
    finally {
      if (search.jump === controller) {
        search.locating = false;
        if (search === state) draw();
      }
    }
  }

  return {
    get active() { return Boolean(state); },
    get current() { return state?.current; },
    reset,
    start(view, query) {
      reset();
      if (!view || !query) return;
      const search = state = {view, query, results:[], eventIds:new Set(), older:null, controller:new AbortController(), loading:true};
      draw();
      timer = setTimeout(() => {
        search.loading = false;
        void request(search);
      }, 160);
    },
    move(direction) {
      const total = state?.results.length;
      if (!total) return;
      const current = state.results.findIndex(row => row.event_id === state.current);
      const index = current < 0 ? 0 : (current + direction + total) % total;
      void select(state.results[index]);
    }
  };
}
