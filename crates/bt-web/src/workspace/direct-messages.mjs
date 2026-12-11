import {$, button, element} from './dom.mjs';
import {messageId, wireTime} from './live.mjs';
import {conversation} from './thread.mjs';
import {mergeChatEvents, sessionChat} from './chat-window.mjs';
import {markUnread} from './notifications.mjs';

function stored(key) {
  try { return new Map(JSON.parse(sessionStorage.getItem(key) || '[]')); }
  catch { return new Map(); }
}

function save(key, map) {
  try { sessionStorage.setItem(key, JSON.stringify([...map])); } catch {}
}

export function directMessages({live, storageKey, roster, own, name, avatar, enterToSend, onSelect, render, download, notices, onView}) {
  const draftsKey = storageKey + '.drafts', drafts = stored(draftsKey);
  const notes = live ? null : stored(storageKey);
  const input = $('direct-input'), thread = $('direct-thread'), status = $('direct-status');
  let view;

  const heading = $('direct-list').querySelector('h2');
  const toggle = button('Direct messages', () => {
    const open = $('contacts').hidden;
    $('contacts').hidden = !open;
    toggle.setAttribute('aria-expanded',String(open));
    try { localStorage.setItem(storageKey+'.contacts-open',String(open)); } catch {}
  }, 'contacts-toggle');
  let expanded = false;
  try { expanded = localStorage.getItem(storageKey+'.contacts-open') === 'true'; } catch {}
  $('contacts').hidden = !expanded;
  toggle.setAttribute('aria-expanded',String(expanded));
  toggle.setAttribute('aria-controls','contacts'); heading.replaceChildren(toggle);

  function directory() {
    $('direct-list').hidden = false;
    if (view) $('direct-title').textContent = name(view.peer) + (view.peer === own() ? ' (you)' : '');
    $('contacts').replaceChildren(...roster().map(id => {
      const item = button(null, () => onSelect(id), 'sidebar-item');
      item.dataset.peer = id;
      markUnread(item, notices?.isUnread('dm/'+id));
      item.append(avatar(id), element('span', name(id) + (id === own() ? ' (you)' : '')));
      if (view?.peer === id) item.setAttribute('aria-current','page');
      return item;
    }));
  }
  function controls() {
    $('direct-send').disabled = !view?.ready || view.sending || !input.value.trim();
    $('direct-export').hidden = !download || !live || !view?.ready;
  }
  function remember(peer, draft) {
    if (draft) drafts.set(peer, draft); else drafts.delete(peer);
    save(draftsKey, drafts);
  }
  function acknowledge(v, id) {
    if (drafts.get(v.peer)?.id !== id) return;
    remember(v.peer, null);
    if (view?.peer === v.peer) { input.value = ''; controls(); }
  }
  function include(v, events) {
    let added = false;
    for (const block of conversation(events)) {
      if (block.type !== 'message' || block.role !== 'User') continue;
      const id = block.event.payload.MessageAppended.message.message_id;
      if (block.author === own()) acknowledge(v, id);
      if (v.rows.has(id)) continue;
      v.rows.set(id, block);
      added = true;
    }
    return added;
  }
  function paint(v, position) {
    const height = thread.scrollHeight, top = thread.scrollTop;
    const atEnd = height - top - thread.clientHeight < 48;
    thread.replaceChildren();
    if (v.older != null) thread.append(button('Earlier messages', () => earlier(v), 'text-button'));
    const rows = [...v.rows.values()].sort((a,b) => a.event.seq_id - b.event.seq_id);
    for (const block of rows) thread.append(render(block, v.peer, v.chat?.event));
    if (!rows.length) thread.append(element('p', 'Start a conversation with '+name(v.peer)+'.', 'empty'));
    if (position === 'prepend') thread.scrollTop = top + thread.scrollHeight - height;
    else if (position === 'end' || atEnd) thread.scrollTop = thread.scrollHeight;
    else thread.scrollTop = top;
  }
  async function earlier(v) {
    if (view !== v || v.loading || v.older == null) return;
    v.loading = true;
    try {
      const page = await v.chat.window(v.older, v.controller.signal);
      if (view !== v) return;
      include(v, mergeChatEvents(page.context, page.events)); v.older = page.older; paint(v, 'prepend');
    } catch (error) { if (view === v) status.textContent = error.message; }
    finally { v.loading = false; }
  }
  async function connect(v) {
    const signal = v.controller.signal;
    status.textContent = 'Opening conversation…';
    try {
      const session = await live.json('/direct', {peer:v.peer}, signal);
      if (view !== v) return;
      v.path = '/sessions/'+session.session_id;
      v.branch = session.branch_id;
      v.chat = sessionChat(live, session.session_id);
      const page = await v.chat.window(null, signal);
      if (view !== v) return;
      v.ready = true; v.older = page.older; v.cursor = page.cursor ?? 0;
      include(v, mergeChatEvents(page.context, page.events)); paint(v, 'end'); controls();
      onView?.();
      await live.watch(session.session_id, v.cursor, signal, event => {
        if (view === v && include(v, [event])) {
          v.cursor = event.seq_id; paint(v); onView?.();
        }
      }, message => {
        if (view === v && !v.sendError) status.textContent = message === 'Live' ? '' : message;
      });
    } catch (error) {
      if (view !== v) return;
      status.textContent = error.message+' ';
      status.append(button('Retry', () => { if (view === v) void connect(v); }, 'text-button'));
    }
  }
  function recordedBlock(note, index) {
    // Earlier recorded previews kept plain strings without timestamps.
    return {role:'User', local:true, author:own(), text:typeof note === 'string' ? note : note.text,
      event:{seq_id:index, occurred_at:note.at}};
  }
  function show(peer) {
    if (view?.peer === peer && view) { directory(); return; }
    view?.controller.abort(); view = null;
    $('direct-view').hidden = !peer; $('workspace').hidden = Boolean(peer);
    thread.replaceChildren(); status.textContent = ''; input.value = '';
    if (peer) {
      const v = view = {peer, rows:new Map(), ready:!live, controller:new AbortController()};
      input.placeholder = 'Message '+name(peer)+'…';
      input.value = drafts.get(peer)?.text || '';
      if (live) void connect(v);
      else {
        for (const [i, note] of (notes.get(peer) || []).entries()) v.rows.set(i, recordedBlock(note,i));
        status.textContent = 'Only in this browser';
        paint(v, 'end');
      }
    }
    directory(); controls();
  }
  input.oninput = () => {
    if (!view) return;
    remember(view.peer, input.value ? {id:messageId(), text:input.value} : null);
    if (view.sendError) { view.sendError = false; status.textContent = ''; }
    controls();
  };
  input.onkeydown = event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && enterToSend()) {
      event.preventDefault(); input.form.requestSubmit();
    }
  };
  input.form.onsubmit = async event => {
    event.preventDefault();
    const v = view, draft = drafts.get(v?.peer);
    if (!v?.ready || v.sending || !draft?.text.trim()) return;
    v.sending = true; v.sendError = false; controls();
    try {
      if (live) {
        await live.json(v.path+'/chat', {branch_id:v.branch, message_id:draft.id, text:draft.text.trim()});
      } else {
        const list = notes.get(v.peer) || [], note = {text:draft.text.trim(), at:wireTime()};
        v.rows.set(list.length, recordedBlock(note, list.length)); list.push(note);
        notes.set(v.peer, list); save(storageKey, notes); paint(v, 'end');
      }
      acknowledge(v, draft.id);
      if (view === v && live) status.textContent = '';
    } catch (error) {
      if (view === v && drafts.get(v.peer)?.id === draft.id) {
        v.sendError = true;
        status.textContent = error.message+' Send again to retry.';
      }
    } finally {
      v.sending = false;
      if (view === v) controls();
    }
  };
  $('direct-export').onclick = async () => {
    const v = view;
    if (!download || !v?.ready || !live) return;
    try {
      const blob = await live.download(v.path+'/task.bttrace');
      if (view === v) download(blob, v.path.split('/').pop()+'.bttrace');
    } catch (error) { if (view === v) status.textContent = error.message; }
  };
  return {show, directory, position:() => view?.ready ? {key:'dm/'+view.peer, through:view.cursor} : null};
}
