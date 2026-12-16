import {$, button, element} from './dom.mjs';
import {liveClient, messageId, wireTime} from './live.mjs';
import {conversation, timestamp} from './thread.mjs';
import {mergeChatEvents, sessionChat} from './chat-window.mjs';
import {markUnread} from './notifications.mjs';

function stored(key) {
  try { return new Map(JSON.parse(sessionStorage.getItem(key) || '[]')); }
  catch { return new Map(); }
}

function save(key, map) {
  try { sessionStorage.setItem(key, JSON.stringify([...map])); } catch {}
}

export function recordedDirectActivity(storageKey) {
  return new Map(Array.from(stored(storageKey), ([id,notes]) =>
    [id,timestamp(Array.isArray(notes) && notes.at(-1)?.at).getTime() || 0]));
}

export function directMessages({live, storageKey, roster, own, name, avatar, enterToSend, onSelect, render, download, notices, onView, onActivity}) {
  const draftsKey = storageKey + '.drafts', drafts = stored(draftsKey);
  const notes = live ? null : stored(storageKey);
  const input = $('direct-input'), thread = $('direct-thread'), status = $('direct-status');
  const history = $('direct-history');
  const title = peer => peer === own() ? 'Saved messages' : name(peer);
  let view;

  function directory() {
    if (view) $('direct-title').textContent = title(view.peer);
    $('contacts').replaceChildren(...roster().map(id => {
      const item = button(null, () => onSelect(id), 'sidebar-item');
      item.dataset.peer = id;
      item.toggleAttribute('data-self', id === own());
      item.dataset.updated = timestamp(notes?.get(id)?.at(-1)?.at).getTime() || 0;
      markUnread(item, notices?.isUnread('dm/'+id));
      item.append(avatar(id), element('span', title(id)));
      if (view?.peer === id) item.setAttribute('aria-current','page');
      return item;
    }));
  }
  function controls() {
    $('direct-send').disabled = !view?.ready || Boolean(view.archive) || view.sending || !input.value.trim();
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
      if (!v.archive && block.author === own()) acknowledge(v, id);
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
    if (!rows.length) thread.append(element('p', v.archive ? 'No earlier messages.' :
      v.peer === own() ? 'Save a note for yourself.' : 'Start a conversation with '+name(v.peer)+'.', 'empty'));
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
      const session = v.archive || await live.json('/direct', {peer:v.peer}, signal);
      if (view !== v) return;
      if (!v.archive) {
        v.archives = session.archives || [];
        history.replaceChildren(new Option('Current messages',''), ...v.archives.map(a =>
          new Option('Earlier · '+a.name, a.session_id)));
        history.hidden = !v.archives.length;
      }
      v.client = v.archive ? liveClient(null, undefined, '/w/'+encodeURIComponent(v.archive.space), own()) : live;
      v.path = '/sessions/'+session.session_id;
      v.branch = session.branch_id;
      v.chat = sessionChat(v.client, session.session_id);
      const page = await v.chat.window(null, signal);
      if (view !== v) return;
      v.ready = true; v.older = page.older; v.cursor = page.cursor ?? 0;
      include(v, mergeChatEvents(page.context, page.events)); paint(v, 'end'); controls();
      if (v.archive) { status.textContent = 'Earlier messages · Read only'; return; }
      onView?.();
      await live.watch(session.session_id, v.cursor, signal, event => {
        if (view === v && include(v, [event])) {
          v.cursor = event.seq_id; paint(v); onView?.(); onActivity?.();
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
  history.onchange = () => {
    if (view) show(view.peer, view.archives.find(a => a.session_id === history.value));
  };
  function show(peer, archive) {
    if (view && view.peer === peer && view.archive === archive) { directory(); return; }
    const archives = view?.archives;
    view?.controller.abort(); view = null;
    history.hidden = !archive;
    input.hidden = $('direct-send').hidden = Boolean(archive);
    $('direct-view').hidden = !peer; $('workspace').hidden = Boolean(peer);
    thread.replaceChildren(); status.textContent = ''; input.value = '';
    if (peer) {
      const v = view = {peer, archive, archives, rows:new Map(), ready:!live, controller:new AbortController()};
      input.placeholder = peer === own() ? 'Save a note…' : 'Message '+name(peer)+'…';
      input.value = archive ? '' : drafts.get(peer)?.text || '';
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
    if (!v?.ready || v.archive || v.sending || !draft?.text.trim()) return;
    v.sending = true; v.sendError = false; controls();
    try {
      if (live) {
        await live.json(v.path+'/chat', {branch_id:v.branch, message_id:draft.id, text:draft.text.trim()});
        onActivity?.();
      } else {
        const list = notes.get(v.peer) || [], note = {text:draft.text.trim(), at:wireTime()};
        v.rows.set(list.length, recordedBlock(note, list.length)); list.push(note);
        notes.set(v.peer, list); save(storageKey, notes); directory(); paint(v, 'end');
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
      const blob = await v.client.download(v.path+'/task.bttrace');
      if (view === v) download(blob, v.path.split('/').pop()+'.bttrace');
    } catch (error) { if (view === v) status.textContent = error.message; }
  };
  return {show, directory, position:() => view?.ready && !view.archive ? {key:'dm/'+view.peer, through:view.cursor} : null};
}
