import {renderProse} from './prose.mjs';
import {agentNavigation,captureLabel} from './agent-graph.mjs';
import {formatInput,formatOutput,formatFileChange} from './tool-format.mjs';
import {mentionOptions,mentionParts} from './mentions.mjs';
import {model,filterEvents,elapsed,conversation,chatLocation,reportAssignment,reportGroupKey,activityRows,activityIssues,childLinks} from './timeline.js';
import {recordedResponse,textPreview,searchPreview,highlightText} from './submission.js';

const $ = id => document.getElementById(id);
const CHAT_PAGE = 40;
const hosted = location.pathname === '/viewer' || location.pathname.startsWith('/viewer/');
const space = hosted && new URL(location.href).searchParams.get('space');
const api = hosted ? '/viewer/api/task' + (space ? '?space='+encodeURIComponent(space) : '') : '/api/task';
async function preferencesScope() {
  if (!hosted) return 'offline';
  if (space) {
    try {
      const response = await fetch('/api/workspace?space=' + encodeURIComponent(space));
      if (response.ok) {
        const account = (await response.json()).hosted?.account;
        if (account?.subject) return ['viewer',space,account.subject];
      }
    } catch {}
  } else {
    try {
      const name = sessionStorage.getItem('belltower.workspace.participant');
      if (name) return ['viewer',name];
    } catch {}
  }
  return null;
}
const scope = await preferencesScope();
async function workspaceRequest(url, options = {}) {
  const send = () => fetch(url, {...options, headers:{...options.headers,'X-Belltower-Workspace':'1'}});
  let response = await send();
  if (!hosted || response.status !== 401) return response;
  if (space) { location.reload(); return response; }
  const join = $('join');
  const joined = new Promise(resolve => join.addEventListener('close', () => resolve(join.returnValue === 'joined'), {once:true}));
  join.returnValue = ''; $('join-error').textContent = '';
  $('join-form').onsubmit = async event => {
    event.preventDefault();
    try {
      const invite = $('invite'); const token = invite.value.trim(); invite.value = '';
      const result = await fetch('/api/workspace/session',{method:'POST',headers:{Authorization:'Bearer '+token}});
      if (result.ok) join.close('joined'); else $('join-error').textContent = 'Check your workspace invitation.';
    } catch { $('join-error').textContent = 'Could not reach the workspace.'; }
  };
  join.showModal();
  if (await joined) response = await send();
  return response;
}
let task = null, view = null, currentSession = null, page = 0, busy = false;
let pairs = new Map(), links = [], chatBlocks = [];
let agents = [];
const navigation = agentNavigation({tabs:$('session-tabs'), graph:$('agent-tree'), select(id, source) {
  switchSession(id);
  if (source === 'graph' && matchMedia('(max-width:720px)').matches) {
    showGraph(false);
    $('session-tabs').querySelector('[aria-current="true"]')?.focus();
  }
}});
function showGraph(open) {
  $('graph-panel').hidden = !open;
  $('show-agent-graph').setAttribute('aria-expanded', String(open));
  if (open) $('agent-tree').querySelector('[aria-current="true"]')?.focus({preventScroll:true});
}
$('show-agent-graph').onclick = () => showGraph($('graph-panel').hidden);
const reading = new Map(), openGroups = new Set(), openRows = new Set(), rowLimits = new Map();
const query = () => $('search').value.trim();
function node(tag,text,className) {
  const n = document.createElement(tag);
  if (text !== undefined) n.textContent = text;
  if (className) n.className = className;
  return n;
}
function notice(text) { $('notice').textContent = text; $('notice').hidden = !text; }
function title(event) {
  if (event.entry.kind === 'reasoning' && event.entry.title === 'Reasoning summary') return event.entry.title;
  return ({user:'User',assistant:'Assistant',reasoning:'Reasoning',tool_result:'Tool result'})[event.entry.kind] || event.entry.title;
}
function eventTime(e) { return elapsed(e.time === null || view.start === null ? null : e.time - view.start); }
async function openFile(file, joined = false) {
  if (!file || busy) return;
  if (!file.name.toLowerCase().endsWith('.bttrace')) return notice('Choose a .bttrace file.');
  if (file.size > 256 * 1024 * 1024) return notice('This file exceeds the 256 MiB upload limit.');
  busy = true; document.querySelectorAll('.choose').forEach(b => b.disabled = true);
  notice('Opening trace…');
  try {
    if (hosted && !joined) {
      const access = await workspaceRequest(api,{method:'HEAD'});
      if (!access.ok) throw new Error('Join the workspace to open this trace.');
    }
    const response = await workspaceRequest(api,{method:'POST',headers:{'Content-Type':'application/octet-stream','X-Bt-Viewer':'1'},body:file});
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || `Could not open trace (${response.status}).`);
    load(data); notice('');
  } catch (error) { notice(error.message + (task ? ' Your previous trace is still open.' : '')); }
  finally { busy = false; $('file').value = ''; document.querySelectorAll('.choose').forEach(b => b.disabled = false); }
}
function load(data) {
  task = data; view = model(data.document, data.chat_labels?.tools);
  const labels = data.chat_labels;
  for (const session of view.sessions) {
    const names = new Map(Object.entries(session.participants ?? labels?.participants?.[session.session_id] ?? {}));
    session.names = names;
    session.mentions = mentionOptions(Array.from(names, ([subject,name]) => ({subject,name})));
  }
  for (const event of view.events) {
    if (event.session.harness !== 'belltower') continue;
    const {entry,session} = event;
    const peer = labels?.peers?.[entry.id];
    if (peer) event.peer = view.sessions.find(s => s.session_id === peer);
    event.report = labels?.reports?.[entry.id];
    if (!['user','assistant'].includes(entry.kind) && !event.peer) continue;
    const title = entry.kind === 'user' ? session.names.get(entry.title) ?? entry.title : entry.title;
    const text = mentionParts(entry.text,session.mentions).map(part =>
      part.target && part.text === part.target.token ? '@'+part.target.name : part.text).join('');
    event.entry = {...entry,title,text};
  }
  pairs = view.pairs; links = childLinks(view,pairs);
  agents = view.sessions.map(session => ({id:session.session_id, parent:session.member.parent,
    name:session.label, status:captureLabel(session)}));
  reading.clear(); openGroups.clear(); openRows.clear(); rowLimits.clear();
  currentSession = data.document.task.root; page = 0; $('search').value = '';
  document.body.classList.add('reviewing'); $('welcome').hidden = true; $('workspace').hidden = false;
  const incomplete = data.document.task.warnings.length || view.sessions.some(s => s.health.incomplete_tail || s.health.malformed_records || s.health.pending_tools);
  const open = view.sessions.some(s => s.lifecycle?.state === 'open');
  const status = $('capture-warning');
  status.hidden = !incomplete && !open;
  status.textContent = incomplete ? 'Incomplete capture' : 'Captured with an open session';
  renderSummary(); renderUsage(data.usage); renderNavigation(); updateConversation(true);
}
function spendLabel(usage) {
  const cost = usage.cost;
  if (!usage.calls) return 'No model calls';
  const parts = [usage.calls + (usage.calls === 1 ? ' call' : ' calls')];
  if (cost.settled_calls) parts.unshift('$' + cost.usd + ' settled');
  if (cost.estimated_calls) parts.push('$' + cost.estimated_usd + ' estimated for ' + cost.estimated_calls + (cost.estimated_calls === 1 ? ' call' : ' calls'));
  if (cost.pending_calls) parts.push(cost.pending_calls + ' pending');
  return parts.join(' · ');
}
function renderUsage(usage) {
  const native = usage?.source === 'native';
  const details = $('trace-usage');
  details.hidden = !native;
  details.open = false;
  $('observational-usage').hidden = usage?.source !== 'observational';
  if (!native) return;
  $('usage-total').textContent = 'Task model spend · ' + spendLabel(usage.total);
  const names = new Map(view.sessions.map(session => [session.session_id, session.label]));
  $('usage-sessions').replaceChildren(...usage.sessions.map(session =>
    node('li', (names.get(session.session_id) ?? session.session_id) + ' · ' + spendLabel(session.usage))));
}
function renderSummary() {
  const text = recordedResponse(view)?.entry.text || 'No summary available.';
  const preview = textPreview(text,400,3);
  renderProse($('summary-prose'),preview.text);
  $('expand-summary').hidden = !preview.truncated;
  $('expand-summary').textContent = 'Read full summary';
  $('expand-summary').setAttribute('aria-expanded','false');
  $('expand-summary').onclick = () => {
    const expanded = $('expand-summary').getAttribute('aria-expanded') !== 'true';
    renderProse($('summary-prose'),expanded ? text : preview.text); $('summary-prose').scrollTop = 0;
    $('expand-summary').textContent = expanded ? 'Show less' : 'Read full summary';
    $('expand-summary').setAttribute('aria-expanded',String(expanded));
  };
}
function updateConversation(latest = false, target) {
  if (!view) return;
  // Keep only conversational activity; transport/status bookkeeping stays in the package.
  let events = filterEvents(view.events,{session:currentSession}).filter(e =>
    ['user','assistant','tool_call','tool_result','error','incomplete','malformed'].includes(e.entry.kind)
    || (e.peer && e.entry.title !== 'Sent · Result')
    || (e.session.harness === 'belltower' && e.entry.kind === 'status' && (e.entry.title.startsWith('Received · ') || e.entry.title.includes('queued a follow-up') || e.entry.title === 'session.queued_message.resolved'))
    || (e.entry.kind === 'reasoning' && e.entry.text && !e.entry.text.startsWith('No readable reasoning supplied'))
    || formatFileChange(e.entry,e.session.harness));
  if (query()) {
    const matches = filterEvents(events,{search:query()});
    const keys = new Set(matches.flatMap(e => [e.key,pairs.get(e.key)?.key]));
    const reports = new Set(matches.map(reportGroupKey).filter(Boolean));
    events = events.filter(e => keys.has(e.key) || reports.has(reportGroupKey(e)));
  }
  chatBlocks = conversation(events);
  const location = target && chatLocation(chatBlocks, target, pairs, CHAT_PAGE);
  page = location?.page ?? (latest ? Math.max(0,Math.ceil(chatBlocks.length / CHAT_PAGE) - 1) : 0);
  renderConversation();
  $('conversation').scrollTop = latest ? $('conversation').scrollHeight : 0;
  if (query()) revealMatch();
}
function renderNavigation() {
  navigation.update(scope, task.document.task.root, currentSession, agents);
}
function switchSession(id) {
  navigation.reveal(id);
  reading.set(currentSession,{page,y:$('conversation').scrollTop,search:$('search').value});
  currentSession = id; const saved = reading.get(id); $('search').value = saved?.search || '';
  renderNavigation(); updateConversation(!saved);
  if (!saved) return;
  page = Math.min(saved.page,Math.max(0,Math.ceil(chatBlocks.length / CHAT_PAGE) - 1));
  renderConversation(); $('conversation').scrollTop = saved?.y || 0;
}
function pagination() {
  const pages = Math.max(1,Math.ceil(chatBlocks.length / CHAT_PAGE));
  $('pagination').hidden = pages <= 1; $('page-label').textContent = `${page + 1} / ${pages}`;
  $('previous-page').disabled = page === 0; $('next-page').disabled = page + 1 >= pages;
}
function prosePreview(parent,text,compact = false) {
  const preview = query() ? searchPreview(text,query()) : compact ? textPreview(text,120,1) : textPreview(text);
  const prose = node('div',undefined,'prose message-prose');
  const fill = text => { renderProse(prose,text); highlightText(prose,query()); };
  fill(preview.text); parent.append(prose);
  if (preview.truncated) {
    const more = node('button','Read full message','text-button'); more.setAttribute('aria-expanded','false');
    more.onclick = () => {
      const expanded = more.getAttribute('aria-expanded') !== 'true';
      fill(expanded ? text : preview.text); prose.scrollTop = 0; prose.classList.toggle('expanded',expanded);
      more.textContent = expanded ? 'Show less' : 'Read full message'; more.setAttribute('aria-expanded',String(expanded));
    };
    parent.append(more);
  }
}
function attachedImages(parent, event) {
  for (const {hash,requests} of task.chat_labels?.images?.[event.session.session_id]?.[event.entry.id] || []) {
    const attachment = task.images?.[hash];
    if (!attachment) continue;
    const detail = node('details');
    detail.append(node('summary','View image'));
    detail.ontoggle = () => {
      if (!detail.open || detail.querySelector('img')) return;
      const image = node('img'); image.alt = 'Recorded image'; image.className = 'trace-image';
      image.src = 'data:' + attachment.media_type + ';base64,' + attachment.data;
      detail.append(image, node('code',hash));
      for (const request of requests || [])
        detail.append(node('div','Prepared for ' + request, 'activity-meta'));
    };
    parent.append(detail);
  }
}
function activityRecord(e, pairedResult = null) {
  const row = node('div',undefined,'activity-row'); row.dataset.key = e.key;
  const details = node('details',undefined,'activity-record');
  const summary = node('summary');
  const change = formatFileChange(e.entry,e.session.harness);
  const result = e.entry.kind === 'tool_call' ? formatOutput(pairedResult?.entry || pairs.get(e.key)?.entry) : e.entry.kind === 'tool_result' ? formatOutput(e.entry) : null;
  const input = change || (e.entry.kind === 'tool_call' ? formatInput(e.entry,result) : null);
  const heading = node('span',input?.title || title(e),'activity-name');
  heading.title = input?.title || title(e);
  summary.append(heading);
  const status = change?.status || result?.status || '';
  if (status && status !== 'Result recorded') summary.append(node('span',status,`activity-status ${change?.tone || result?.tone || ''}`));
  summary.append(node('time',eventTime(e),'activity-time'));
  details.append(summary);
  details.open = openRows.has(e.key) || !!query();
  details.ontoggle = () => { if (details.isConnected && !query()) details.open ? openRows.add(e.key) : openRows.delete(e.key); };
  function content(event, sections) {
    const body = node('div',undefined,'activity-content');
    const meta = node('div',undefined,'activity-meta');
    if (event.key !== e.key) { meta.append(node('time',eventTime(event))); body.append(meta); }
    for (const part of sections) {
      body.append(node('h3',part.label,'tool-label'));
      const text = node('pre',undefined,`tool-text ${part.style || ''}`);
      function fill(value) {
        text.replaceChildren();
        if (part.style === 'diff') {
          for (const line of value.split('\n')) text.append(node('span',line + '\n',line.startsWith('+') ? 'diff-add' : line.startsWith('-') ? 'diff-remove' : 'diff-context'));
        } else text.textContent = value;
        highlightText(text,query());
      }
      const preview = searchPreview(part.text,query(),1200,6);
      fill(preview.text); body.append(text);
      if (preview.truncated) {
        const more = node('button','Show full content','text-button');
        more.setAttribute('aria-expanded','false');
        more.onclick = () => {
          const expanded = more.getAttribute('aria-expanded') !== 'true';
          fill(expanded ? part.text : preview.text); text.scrollTop = 0;
          more.textContent = expanded ? 'Show less' : 'Show full content';
          more.setAttribute('aria-expanded',String(expanded));
        }; body.append(more);
      }
    }
    attachedImages(body,event);
    details.append(body);

  }
  if (input) content(e,input.sections);
  else if (result) content(e,result.sections);
  else content(e,[{label:title(e),text:e.entry.text || '(Empty content)'}]);
  if (pairedResult) content(pairedResult,formatOutput(pairedResult.entry).sections);
  row.append(details);
  highlightText(summary,query());
  return row;
}
function jumpToAssignment(delivery) {
  const original = reportAssignment(view.events, delivery);
  if (!original) return;
  clearTimeout(searchTimer);
  $('search').value = '';
  updateConversation(false, original);
  const target = $('conversation').querySelector(`[data-key="${CSS.escape(original.key)}"]`);
  target?.focus({preventScroll:true});
  target?.scrollIntoView({block:'center'});
}

function renderConversation() {
  $('conversation').dataset.session = currentSession;
  const thread = node('div',undefined,'chat-thread'); $('conversation').replaceChildren(thread);
  if (!chatBlocks.length) thread.append(node('p','No matching messages or tools.','empty-list'));
  for (const block of chatBlocks.slice(page * CHAT_PAGE,(page + 1) * CHAT_PAGE)) {
    const e = block.events[0];
    if (block.type === 'message') {
      const article = node('article',undefined,`chat-message ${e.entry.kind}`); article.dataset.key = e.key;
      if (['Sent · Instruction', 'Sent · Question'].includes(e.entry.title)) article.tabIndex = -1;
      const meta = node('div',undefined,'message-meta');
      const speaker = e.session.harness === 'belltower'
        ? (e.entry.kind === 'user' ? e.entry.title : e.session.member.parent ? e.session.label : 'Task agent')
        : (e.entry.kind === 'user' ? 'User' : e.session.harness === 'codex' ? 'Codex' : 'Claude');
      if (e.peer) {
        if (e.entry.title.startsWith('Sent · ')) meta.append(node('span',e.session.label+' →'));
        const link = node('button',e.peer.label,'text-button');
        link.onclick = () => switchSession(e.peer.session_id);
        meta.append(link,node('span',e.entry.title.split(' · ').at(-1)));
      } else meta.append(node('span',speaker));
      meta.append(node('time',eventTime(e)));
      const replyModel = task.reply_models?.[e.session.session_id]?.[e.entry.id];
      if (replyModel) meta.append(node('span',replyModel,'reply-model'));
      article.append(meta);
      const bubble = node('div',undefined,'message-bubble');
      if (!task.chat_labels?.images?.[e.session.session_id]?.[e.entry.id]) prosePreview(bubble,e.entry.text,e.entry.kind === 'user' && e.entry.text.length > 1800);
      attachedImages(bubble,e);
      article.append(bubble);
      if (reportGroupKey(e)) {
        const assignments = node('div',undefined,'report-assignments');
        assignments.append(node('span','Assignments'));
        for (const [index, delivery] of block.events.entries()) {
          const link = node('button',String(index + 1),'text-button');
          link.setAttribute('aria-label','Open assignment ' + (index + 1));
          link.onclick = () => jumpToAssignment(delivery);
          assignments.append(link);
        }
        article.append(assignments);
      }
      thread.append(article);
    } else {
      const group = node('details',undefined,'activity-group'); group.dataset.key = e.key;
      const count = block.events.filter(e => e.entry.kind === 'tool_call').length;
      const reasoning = block.events.filter(e => e.entry.kind === 'reasoning').length;
      const changes = block.events.filter(e => formatFileChange(e.entry,e.session.harness)).length;
      const summary = node('summary');
      const label = [count && `${count} tool ${count === 1 ? 'call' : 'calls'}`,reasoning && `${reasoning} reasoning ${reasoning === 1 ? 'record' : 'records'}`,changes && `${changes} file ${changes === 1 ? 'change' : 'changes'}`].filter(Boolean).join(' · ') || `${block.events.length} activity ${block.events.length === 1 ? 'record' : 'records'}`;
      summary.append(node('span',label),node('span',`${eventTime(e)} – ${eventTime(block.events.at(-1))}`,'activity-time'));
      const issues = activityIssues(block.events,pairs);
      if (issues.failed) summary.append(node('span',`${issues.failed} failed`,'group-issue error'));
      if (issues.unmatched) summary.append(node('span',`${issues.unmatched} unmatched`,'group-issue unknown'));
      group.append(summary);
      const items = node('div',undefined,'activity-items'); items.tabIndex = 0;
      items.setAttribute('role','region'); items.setAttribute('aria-label',`Tool activity at ${eventTime(e)}`);
      group.append(items);
      // Render long groups only when opened, in bounded batches.
      const rows = activityRows(block,pairs);
      let offset = 0;
      const more = node('button','Show more activity','text-button');
      function appendBatch(end = offset + 100) {
        more.remove();
        for (const {event,result} of rows.slice(offset,end)) items.append(activityRecord(event,result));
        offset = Math.min(end,rows.length); rowLimits.set(e.key,offset);
        if (offset < rows.length) items.append(more);
      }
      more.onclick = () => appendBatch();
      group.ontoggle = () => {
        if (!group.isConnected) return;
        if (group.open) { if (!query()) openGroups.add(e.key); if (!offset) appendBatch(); }
        else if (!query()) openGroups.delete(e.key);
      };
      if (openGroups.has(e.key) || query()) {
        group.open = true;
        appendBatch(rowLimits.get(e.key) || 100);
      }
      thread.append(group);
      for (const link of links.filter(l => block.events.some(record => record.key === l.call.key))) {
        const card = node('button',undefined,'child-session');
        const name = formatInput(link.call.entry).title.replace(/^Delegate · /,'');
        card.append(node('span',`↳ ${name}`,'child-name'),node('time',eventTime(link.call),'activity-time'),node('span','→'));
        card.setAttribute('aria-label',`Open ${link.child.label}: ${name}`);
        card.onclick = () => switchSession(link.child.session_id);
        thread.append(card);
      }
    }
  }
  pagination();

}

function revealMatch() {
  const target = $('conversation').querySelector('mark');
  if (!target) return;
  // Reveal nested matches without moving the fixed page or summary.
  for (const parent of [target.closest('.tool-text'),target.closest('.message-prose'),target.closest('.activity-items'),$('conversation')]) {
    if (!parent) continue;
    const box = parent.getBoundingClientRect(), mark = target.getBoundingClientRect();
    parent.scrollTop += mark.top - box.top - parent.clientHeight / 3;
  }
}
document.querySelectorAll('.choose').forEach(b => b.onclick = () => $('file').click());
$('file').onchange = e => openFile(e.target.files[0]);
for (const type of ['dragenter','dragover']) document.addEventListener(type,e => { e.preventDefault(); $('dropzone').classList.add('dragging'); });
document.addEventListener('dragleave',e => { if (!e.relatedTarget) $('dropzone').classList.remove('dragging'); });
document.addEventListener('drop',e => { e.preventDefault(); $('dropzone').classList.remove('dragging'); openFile(e.dataTransfer.files[0]); });
let searchTimer;
$('search').oninput = () => { clearTimeout(searchTimer); searchTimer = setTimeout(() => updateConversation(),120); };
for (const [id,delta] of [['previous-page',-1],['next-page',1]]) $(id).onclick = () => {
  page += delta; renderConversation(); $('conversation').scrollTop = 0; if (query()) revealMatch();
};
const requestedTask = new URL(location.href).searchParams.get('task');
if (hosted && requestedTask && /^[0-9a-f-]{36}$/i.test(requestedTask)) {
  notice('Opening trace…');
  workspaceRequest((space ? '/w/'+encodeURIComponent(space) : '')+'/sessions/'+requestedTask+'/task.bttrace').then(async response => {
    if (!response.ok) throw new Error('Could not open this workspace trace.');
    await openFile(new File([await response.blob()],'task.bttrace'),true);
  }).catch(error => notice(error.message));
} else if (!hosted) fetch(api).then(async response => {
  if (response.ok) load(await response.json());
  else if (response.status !== 404) throw new Error('Could not load the trace.');
}).catch(() => notice('Could not reach the local viewer. Check that bt-record serve is running.'));
