import {imageInput} from './live.mjs';
import {renderProse} from './prose.mjs';
import {addressesPerson, bindMentions, mentionOptions, mentionParts} from './mentions.mjs';
import {previewSpaces, bindSpaces, audienceLabel, chooseAudience} from './preview.mjs';
import {fileBrowser} from './file-browser.mjs';
import {fileView, treeEntries} from './files.mjs';
import {activitySummary, appendChunk, callModel, conversation, kind, reportExcerpt, timestamp, toolLabel, toolOutcome} from './thread.mjs';
import {agentActivity, fixedRate, rateRange, sortedRows, modelFeatures, modelLatency, modelModality, modelRate, mentionsAgent, liveClient, messageId, wireTime} from './live.mjs';

const $ = id => document.getElementById(id);
const timestampFormat = new Intl.DateTimeFormat(undefined, {hour:'2-digit', minute:'2-digit', second:'2-digit'});
const pretty = value => JSON.stringify(value, null, 2);
const turnLabels = {
  QueuedFollowUp:'Queued follow-up', RelatedSessionMessage:'Agent handoff',
  ApprovalResume:'Resumed after approval', InputResume:'Resumed after input', SteerFollowUp:'Steered follow-up'
};

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

// Derive the hue from the recorded identity so every client gets the same color.
function tint(node, identity) {
  let hash = 2166136261;
  for (let i = 0; i < identity.length; i++) hash = Math.imul(hash ^ identity.charCodeAt(i), 16777619);
  const hue = (hash >>> 0) * 360 / 2 ** 32;
  node.style.setProperty('--speaker', `oklch(44% 0.12 ${hue})`);
  return node;
}

function button(text, onClick, className) {
  const node = element('button', text, className);
  node.type = 'button';
  node.addEventListener('click', onClick);
  return node;
}

function endpointTable(endpoints, model, currentTag, choose) {
  const table = element('table', null, 'endpoint-table');
  table.setAttribute('aria-labelledby', 'endpoint-heading');
  const head = table.createTHead().insertRow();
  const body = table.createTBody();
  const modality = modelModality(model.details) || '—';
  const reasoning = route => route.supported_parameters.some(p => ['reasoning','include_reasoning','reasoning_effort'].includes(p));
  const columns = [
    ['Provider', r => r.provider], ['Input', r => fixedRate(r.input_usd_per_token)],
    ['Output', r => fixedRate(r.output_usd_per_token)], ['Latency', r => r.latency_p50_ms],
    ['Model modality', () => modality], ['Reasoning', r => Number(reasoning(r))]
  ];
  const rows = [];
  let sortKey, descending;
  for (const [label, get] of columns) {
    const column = element('th');
    column.scope = 'col';
    const toggle = button(label, () => {
      descending = sortKey === label && !descending;
      sortKey = label;
      for (const th of head.cells) th.removeAttribute('aria-sort');
      column.setAttribute('aria-sort', descending ? 'descending' : 'ascending');
      body.append(...sortedRows(rows, item => get(item.route), descending).map(item => item.row));
    }, 'sort-column');
    if (label === 'Latency') toggle.title = 'Median time to first token over the past 30 minutes';
    column.append(toggle);
    head.append(column);
  }
  for (const route of endpoints) {
    const row = body.insertRow();
    rows.push({row,route});
    const provider = element('th');
    const pick = button(route.provider, () => choose(route.tag), 'route-name');
    pick.disabled = !route.tag;
    if (route.tag && route.tag === currentTag) pick.setAttribute('aria-current', 'true');
    if (route.tag) row.onclick = e => { if (!pick.contains(e.target)) pick.click(); };
    provider.scope = 'row';
    if (route.tag) pick.append(' ', element('small', route.tag));
    provider.append(pick);
    const specs = [route.quantization?.toUpperCase(),
      route.context_tokens && route.context_tokens.toLocaleString() + ' context',
      route.max_output_tokens && route.max_output_tokens.toLocaleString() + ' max output',
      fixedRate(route.cache_read_usd_per_token) != null && modelRate(route.cache_read_usd_per_token) + ' cached input'
    ].filter(Boolean);
    if (specs.length) provider.append(element('small', specs.join(' · ')));
    row.append(provider);
    const values = [modelRate(route.input_usd_per_token), modelRate(route.output_usd_per_token),
      modelLatency(route.latency_p50_ms), modality, reasoning(route) ? 'Yes' : 'Unlisted'];
    values.forEach((value, i) => {
      const cell = row.insertCell();
      cell.textContent = value;
      cell.dataset.label = columns[i + 1][0];
      if (value === '—') cell.title = 'Not reported';
    });
  }
  return table;
}

function time(event) {
  const date = timestamp(event.occurred_at);
  const node = element('time', timestampFormat.format(date));
  node.dateTime = date.toISOString();
  node.title = date.toLocaleString();
  return node;
}

function highlight(node, text, query) {
  if (!query) {
    node.append(document.createTextNode(text));
    return;
  }
  const literal = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  let from = 0;
  for (const match of text.matchAll(new RegExp(literal, 'giu'))) {
    node.append(document.createTextNode(text.slice(from, match.index)), element('mark', match[0]));
    from = match.index + match[0].length;
  }
  node.append(document.createTextNode(text.slice(from)));
}

function saveBlob(blob, name) {
  const url = URL.createObjectURL(blob), anchor = element('a');
  anchor.href = url; anchor.download = name; document.body.append(anchor);
  anchor.click(); anchor.remove(); setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
let activePreview;
function closeFile() {
  if (!activePreview) return;
  if (activePreview.url) URL.revokeObjectURL(activePreview.url);
  activePreview = null;
  $('file-body').replaceChildren();
  $('file-download').removeAttribute('href');
  $('file-download').hidden = true;
  $('file-preview').hidden = true;
  $('details-body').hidden = false;
}
function inspect(title, meta, text) {
  $('inspector-title').textContent = title;
  $('inspector-meta').textContent = meta;
  const body = $('inspector-body');
  body.replaceChildren(element('pre',text));
  if (!$('inspector').open) $('inspector').showModal();
  body.scrollTop = 0;
}

function inspectFile(path, read, live = false, downloadFile) {
  closeFile();
  activePreview = {path,read,live,downloadFile};
  $('file-body').textContent = 'Opening file…';
  $('file-meta').textContent = '';
  $('details-body').hidden = true;
  $('file-preview').hidden = false;
  void refreshPreview(activePreview);
}

async function refreshPreview(view) {
  if (!view || view.loading) return;
  view.loading = true;
  try {
    const file = await view.read(view.etag);
    if (view !== activePreview) return;
    if (file) {
      const {blob,size,etag} = file;
      const {fragment,url,caption} = await fileView(view.path,blob,size);
      if (view !== activePreview) { if (url) URL.revokeObjectURL(url); return; }
      const previous = view.url;
      $('file-body').replaceChildren(fragment);
      view.url = url;
      const download = $('file-download');
      download.hidden = !url && !view.downloadFile;
      download.onclick = view.downloadFile && !url ? event => {
        event.preventDefault(); view.downloadFile().catch(error => { $('file-meta').textContent = error.message; });
      } : null;
      if (url) { download.href = url; download.download = view.path.split('/').pop(); }
      else if (view.downloadFile) download.href = '#';
      else download.removeAttribute('href');
      if (previous) URL.revokeObjectURL(previous);
      view.etag = etag;
      view.meta = [size.toLocaleString()+' bytes',caption].filter(Boolean).join(' · ');
    }
    $('file-meta').textContent = view.meta || '';
  } catch (error) {
    if (view === activePreview) {
      if (view.meta) $('file-meta').textContent = view.meta+' · Preview could not refresh';
      else $('file-body').textContent = error.message;
    }
  } finally { view.loading = false; }
}

function evidence(event, label = 'Recorded event') {
  return button(label, () => inspect(label, `${kind(event)} · ${event.event_id}`, pretty(event)), 'evidence');
}

function plainBlock(text, query) {
  const node = element('pre');
  highlight(node, text, query);
  return node;
}

function messageText(text, query, className, mentions) {
  function inline(node, value) {
    if (!mentions) return highlight(node, value, query);
    for (const part of mentionParts(value,mentions)) {
      if (!part.target) { highlight(node,part.text,query); continue; }
      const tag = element('span',null,'person-mention');
      tag.title = part.target.subject;
      highlight(tag,'@'+part.target.name,query);
      node.append(tag);
    }
  }
  const node = element('div', null, className);
  renderProse(node, text, inline, (target, value) => highlight(target,value,query));
  return node;
}

function prose(text, query, excerpt = text, toggle = 'Read full message', mentions) {
  if (query) return messageText(text, query, 'message-body', mentions);

  let preview = excerpt;
  if (preview.length > 420) {
    const boundary = preview.lastIndexOf(' ', 420);
    preview = `${preview.slice(0, boundary > 0 ? boundary : 420)}…`;
  }
  const content = messageText(preview, '', 'message-body', mentions);
  if (preview === text) return content;

  const wrap = element('div');
  const more = element('details', null, 'text-limit');
  const label = element('summary', toggle);
  more.append(label, messageText(text, '', 'long-text', mentions));
  more.addEventListener('toggle', () => {
    content.hidden = more.open;
    label.textContent = more.open ? 'Show less' : toggle;
  });
  wrap.append(content, more);
  return wrap;
}

function imagePreviews(parent, images, session, live) {
  for (const image of images || []) {
    const details = element('details',null,'recorded-image');
    details.append(element('summary','View image'));
    details.ontoggle = async () => {
      if (!details.open || details.childElementCount > 1 || !live) return;
      const picture = element('img'); picture.alt = 'Recorded image';
      details.append(picture);
      try {
        const blob = await live.download('/sessions/' + session + '/images/' + image.hash);
        if (!details.isConnected) return;
        const url = URL.createObjectURL(blob);
        picture.onload = picture.onerror = () => URL.revokeObjectURL(url);
        picture.src = url;
      } catch (error) { picture.replaceWith(element('span',error.message)); }
    };
    parent.append(details);
  }
}

function tool(item, query, live) {
  const {data, event, result} = item;
  const outcome = toolOutcome(item);
  const details = element('section', null, 'tool');
  const label = element('header', null, 'tool-heading');
  highlight(label, toolLabel(data), query);
  if (!outcome || outcome.is_error) {
    label.append(element('span', outcome ? 'Failed' : 'No recorded result', `tool-state${outcome ? ' error' : ''}`));
  }
  label.append(time(event));
  details.append(label);
  const content = element('div', null, 'tool-content');
  const inputs = element('details', null, 'tool-input');
  inputs.append(element('summary', 'Input'));
  if (data.tool_name === 'write' && typeof data.arguments?.content === 'string') {
    inputs.append(element('div', 'Requested content', 'part-label'), plainBlock(data.arguments.content, query));
  } else if (data.tool_name === 'edit' && typeof data.arguments?.search === 'string' && typeof data.arguments.replace === 'string') {
    inputs.append(element('div', 'Find', 'part-label'), plainBlock(data.arguments.search, query),
      element('div', 'Replace with', 'part-label'), plainBlock(data.arguments.replace, query));
  } else if (data.arguments && data.tool_name !== 'shell') {
    inputs.append(plainBlock(pretty(data.arguments), query));
  }
  if (inputs.childElementCount > 1) { inputs.open = Boolean(query); content.append(inputs); }
  if (outcome) {
    const output = outcome.output;
    if (data.tool_name === 'shell' && output && typeof output === 'object') {
      content.append(element('div', Number.isInteger(output.status) ? `Exit ${output.status}` : 'Output', 'part-label'));
      content.append(plainBlock([output.stdout, output.stderr].filter(Boolean).join('\n') || '(No output)', query));
    } else {
      content.append(element('div', 'Output', 'part-label'), plainBlock(typeof output?.content === 'string' ? output.content : pretty(output), query));
    }
  }
  imagePreviews(content, outcome?.images, event.session_id, live);
  content.append(evidence(event, item.type === 'result' ? 'Result event' : 'Call event'));
  if (result) content.append(evidence(result, 'Result event'));
  if (item.policyApproval) content.append(evidence(item.policyApproval, 'Policy approval'));
  details.append(content);
  return details;
}

function activityMatches(item, query) {
  return (item.text || toolLabel(item.data)).toLowerCase().includes(query)
    || pretty(item.data || '').toLowerCase().includes(query)
    || pretty(item.result?.payload || '').toLowerCase().includes(query);
}

function renderActivity(block, query, live) {
  const group = element('details', null, 'activity');
  const {label, failed, missing} = activitySummary(block.items);
  const heading = element('summary', label);
  if (failed) heading.append(element('span', `${failed} failed`, 'tool-state error'));
  if (missing) heading.append(element('span', `${missing} without result`, 'tool-state'));
  heading.append(time(block.event));
  const body = element('div', null, 'activity-body');
  body.append(...block.items.map(item => tool(item, query, live)));
  group.append(heading, body);
  group.open = Boolean(query);
  return group;
}

function reasoningKey(event, ordinal, summary) {
  return (summary ? 'summary:' : 'reasoning:') + (ordinal == null ? event.event_id : event.turn_id + '/' + ordinal);
}

function reasoningDetails(event, text, query, recorded, summary) {
  const details = element('details', null, 'activity');
  const heading = element('summary', summary ? 'Reasoning summary' : 'Reasoning');
  heading.append(time(event));
  const body = element('div', null, 'tool-content');
  body.append(plainBlock(text, query));
  if (recorded) body.append(evidence(event));
  details.append(heading, body);
  details.open = Boolean(query);
  return details;
}

const validName = name => /^[\p{L}\p{N} ._-]{1,64}$/u.test(name);

async function connect(hosted) {
  const dialog = $('connect-dialog');
  const form = $('connect-form');
  const submit = form.querySelector('button');
  const nameKey = 'belltower.workspace.participant';
  let connected = false;
  const client = liveClient(null, () => { if (connected) location.reload(); }, hosted ? '/w/'+encodeURIComponent(hosted.space) : '');
  async function enter(name) {
    const [{sessions}, {connections}] = await Promise.all([client.json('/chats'), client.json('/connections')]);
    connected = true;
    return {...client, sessions, connections, name};
  }
  if (hosted) return enter(hosted.account.subject);
  let saved;
  try { saved = sessionStorage.getItem(nameKey) || localStorage.getItem(nameKey); } catch {}
  if (saved && validName(saved)) {
    $('connect-name').value = saved;
    try { return await enter(saved); } catch { /* Ask again when the browser session expires. */ }
  }
  return new Promise(resolve => {
    dialog.addEventListener('cancel', event => event.preventDefault());
    form.onsubmit = async event => {
      event.preventDefault();
      const name = $('connect-name').value.trim();
      if (!validName(name)) { $('connect-error').textContent = 'Enter a display name using letters, numbers, spaces, dots, underscores or hyphens.'; return; }
      submit.disabled = true;
      try {
        const join = liveClient($('connect-token').value.trim());
        await join.json('/api/workspace/session', {});
        const workspace = await enter(name);
        try { sessionStorage.setItem(nameKey, name); localStorage.setItem(nameKey, name); } catch {}
        $('connect-token').value = '';
        dialog.close();
        resolve(workspace);
      } catch (error) {
        $('connect-error').textContent = error.status === 401 ? 'The workspace invitation was rejected.' : error.message;
      } finally { submit.disabled = false; }
    };
    dialog.showModal();
  });
}

const recordedTags = new Set([
  'CompletionRequested', 'TurnStarted', 'MessageAppended', 'ToolCallRequested', 'ToolExecutionFinished',
  'ToolApprovalRequested', 'ToolApprovalResolved', 'SessionSpawned',
  'SessionQueuedMessageEnqueued', 'SessionQueuedMessageResolved', 'CompletionFinished', 'RelatedSessionMessageRecorded', 'SessionError', 'ContextCompacted', 'TurnFinished'
]);

async function start() {
  const response = await fetch('/api/workspace'+location.search);
  if (!response.ok) throw new Error('Could not open the workspace.');
  const mode = await response.json();
  const hosted = mode.hosted;
  const live = mode.live ? await connect(hosted) : null;
  const display = id => hosted?.members.find(member => member.subject === id)?.name || id;
  let readers = null;
  const preview = live ? null : previewSpaces(mode);
  const workspace = preview?.isStudy ? mode : {root:null, sessions:[], checks:[], files:[]};
  const tasks = new Map(live?.sessions
    .map(session => [session.session_id, session]) || []);
  const sessions = new Map(workspace.sessions.map(view => {
    const record = view.session;
    return [record.session_id, {...view, name:record.display_name || 'Session', blocks:conversation(view.events)}];
  }));
  let root = sessions.get(workspace.root);
  let firstSpeaker = root?.blocks.find(block => block.role === 'User')?.author;
  let people = [];
  let mentionDirectory, mentionAudience, cachedMentions, refreshMentionMenu;
  let agentsKey;
  const storageKey = `belltower.workspace.v1.${live ? (hosted ? hosted.space + '.' + hosted.account.subject : 'live') : preview.current.id}`;
  const state = {name:'You', enterToSend:true, timestamps:true, chats:[], replies:[]};
  try {
    Object.assign(state, JSON.parse(localStorage.getItem(storageKey)));
  } catch {
    // The workspace also runs with browser storage unavailable.
  }
  if (live) state.name = live.name;
  function save() {
    try {
      localStorage.setItem(storageKey, JSON.stringify(state));
      if (!live) $('compose-status').textContent = 'Only in this browser';
    } catch {
      if (!live) $('compose-status').textContent = 'Browser storage unavailable. Messages last until reload.';
    }
  }

  const sessionPositions = new Map();
  const drafts = new Map();
  const imageDrafts = new Map();
  if (preview && !root && !state.chats.length) {
    state.chats.push({id:messageId(), title:'New chat', messages:[]});
    save();
  }
  const lastChat = preview && state.chats.find(chat => chat.id === state.lastChat);
  let activeChat = lastChat?.id || workspace.root || state.chats[0]?.id;
  let selected = activeChat === workspace.root ? root : null;
  const exportedChats = new Set();
  let sending = false;
  let syncChatNames = () => {};
  let fileTimer;
  let fileVersion = 0;
  let listingKey, listingSession, lastDirectoryRoot, folder = '', cursors = [''], fileNotice = '';
  const expandedFolders = new Set();
  const browser = fileBrowser((path,isFolder) => {
    if (isFolder) {
      closeFile();
      const previous = folder;
      folder = path.replace(/\/$/,'');
      if (previous !== folder) { fileNotice = ''; cursors = ['']; }
      if (live) void loadFiles(true);
      else showRecordedFolder();
    } else if (activePreview?.path !== path) {
      inspectFile(path,etag => {
        if (live) return live.file(fileUrl(root.session.session_id,path),etag);
        const file = workspace.files.find(file => file.name === path);
        if (!file) throw new Error('File not found in this recording.');
        const blob = new Blob([file.text]);
        return {blob,size:blob.size};
      },Boolean(live), live ? () => downloadPath(root.session.session_id,path,false) : null);
    }
  });
  function showRecordedFolder() {
    const prefix = folder ? folder+'/' : '';
    const entries = new Set(workspace.files.filter(f => f.name.startsWith(prefix))
      .map(f => f.name.slice(prefix.length).match(/^[^/]+\/?/u)?.[0]).filter(Boolean));
    suggestPaths(prefix,entries);
    $('files').replaceChildren(...[...entries].sort().map(name => button(name,() => browser.open(prefix+name),'file')));
    if (!entries.size) $('files').textContent = 'No recorded files here.';
  }
  function suggestPaths(prefix,entries) {
    $('file-paths').replaceChildren(...Array.from(entries,name => {
      const option = element('option');
      option.value = '/'+prefix+name;
      return option;
    }));
  }
  const fileUrl = (id,path) => '/sessions/'+id+'/file?'+new URLSearchParams({path});
  async function downloadPath(id, path, folder) {
    const data = await live.download(fileUrl(id,path) + '&download=' + (folder ? 'folder' : 'file'));
    saveBlob(data,path.split('/').pop() + (folder ? '.zip' : ''));
  }
  async function loadFiles(force = false) {
    if (!live || !root) return;
    const id = root.session.session_id;
    if (!force && listingSession === id) return;
    listingSession = id;
    const version = ++fileVersion;
    const list = $('project-files'), status = $('file-status');
    const directory = mode.project_root || root.session.project_root;
    if (lastDirectoryRoot !== undefined && lastDirectoryRoot !== directory) {
      lastDirectoryRoot = directory;
      listingKey = null; fileNotice = ''; cursors = [''];
      expandedFolders.clear();
      browser.reset();
      return;
    }
    lastDirectoryRoot = directory;
    const path = folder, after = cursors.at(-1);
    const scope = $('workspace-scope').querySelector('code');
    const location = [directory.replace(/\/$/,''),path].filter(Boolean).join('/');
    if (scope.textContent !== location) { listingKey = null; $('file-paths').replaceChildren(); list.replaceChildren(); status.textContent = ''; $('file-pages').hidden = true; }
    scope.textContent = location;
    const mobile = $('mobile-files');
    mobile.hidden = false;
    mobile.onclick = () => toggleDetails(true);
    try {
      const query = new URLSearchParams({path,after});
      const {entries,more} = await live.json('/sessions/'+id+'/directory?'+query);
      if (version !== fileVersion || root?.session.session_id !== id) return;
      const key = JSON.stringify([id,path,after,entries]);
      if (listingKey !== key) {
        const prefix = path ? path+'/' : '';
        suggestPaths(prefix,entries);
        list.replaceChildren();
        if (path) {
          const parent = element('li');
          parent.append(button('↑ Parent folder',() => browser.open(path.slice(0,path.lastIndexOf('/')+1)),'file-link'));
          list.append(parent);
        }
        treeEntries(list,entries,prefix,{
          open:subpath => browser.open(subpath),
          children:(subpath,after) => live.json('/sessions/'+id+'/directory?'+new URLSearchParams({path:subpath,after})),
          download:(subpath,folder) => downloadPath(id,subpath,folder),
          report:error => { status.textContent = error.message; },
        }, expandedFolders);
        listingKey = key;
      }
      const label = mode.project_root ? 'Shared files' : 'Project files';
      mobile.textContent = label+' · '+(entries.length === 1 && !more ? entries[0] : location);
      $('file-pages').hidden = !more && cursors.length === 1;
      $('prev-files').disabled = cursors.length === 1;
      $('next-files').disabled = !more;
      $('prev-files').onclick = () => { cursors.pop(); void loadFiles(true); };
      $('next-files').onclick = () => { cursors.push(entries.at(-1)); void loadFiles(true); };
      status.textContent = fileNotice || (entries.length ? '' : 'Empty folder');
    } catch (e) { if (version === fileVersion) status.textContent = e.message; }
    finally { if (version === fileVersion) listingSession = null; }
  }
  function endRename() {
    $('rename-form').hidden = true;
    $('title').hidden = false;
    $('rename-chat').hidden = !live || !root;
  }
  $('rename-chat').onclick = () => {
    $('rename-form').hidden = false;
    $('title').hidden = true;
    $('rename-chat').hidden = true;
    const field = $('chat-name');
    field.value = root.session.display_name || '';
    field.select();
  };
  $('cancel-rename').onclick = endRename;
  $('chat-name').onkeydown = e => { if (e.key === 'Escape') endRename(); };
  $('rename-form').onsubmit = async e => {
    e.preventDefault();
    const target = root;
    const name = $('chat-name').value.trim();
    if (!name) return;
    try {
      await live.json('/sessions/' + target.session.session_id + '/name', {branch_id:target.branch, display_name:name});
      const task = tasks.get(target.session.session_id);
      if (task) task.display_name = name;
      target.session.display_name = name;
      target.name = name;
      if (target === root) endRename();
      renderHeader(); renderChats();
    } catch (error) { setStatus(error.message); }
  };
  let switchingTask = 0;
  const streams = new Map();
  let connectionStatus = '';
  let actionStatus = '';
  let needsRender = false;
  let jumpTurn, matchRecord;

  const thread = $('thread');
  const input = $('message-input');
  const checks = workspace.checks;
  const dates = new Intl.DateTimeFormat(undefined, {month:'short', day:'numeric', year:'numeric'});

  if (hosted) {
    const current = hosted.spaces.find(space => space.id === hosted.space);
    const accountClient = liveClient(null, () => location.reload());
    bindSpaces(current, () => hosted.spaces, name => accountClient.json('/api/spaces', {name}), null,
      current.owner === hosted.account.subject ? () => accountClient.json('/api/spaces/'+current.id+'/invite', {}) : null,
      current.owner === hosted.account.subject ? () => accountClient.json('/api/spaces/'+current.id+'/delete', {}) : null);
    $('delete-chat').onclick = async () => {
      const id = activeChat;
      if (!id || !confirm('Delete this chat and its subagent chats for everyone? Shared files stay in the workspace. The server retains the trace until workspace deletion.')) return;
      try {
        await accountClient.json('/api/spaces/'+current.id+'/chats/'+id+'/delete', {});
        location.assign('/workspace?space='+encodeURIComponent(current.id));
      } catch (error) { setStatus(error.message); }
    };
    for (const item of $('space-form').querySelectorAll('[for=space-members], #space-members, small')) item.hidden = true;
    $('audience-form').querySelector('p').textContent = 'Files are shared across all chats in this workspace.';
    $('chat-audience').onclick = () => selectHostedAudience(readers);
  }

  function chatMembers() {
    return hosted.members.filter(({subject}) => readers === null || subject === state.name || readers.includes(subject));
  }

  let directoryRequest;
  function refreshDirectory() {
    if (!directoryRequest) {
      directoryRequest = liveClient(null).json('/api/workspace?space='+encodeURIComponent(hosted.space))
        .then(({hosted:latest}) => {
          if (JSON.stringify(hosted.members) === JSON.stringify(latest.members)) return;
          hosted.members = latest.members;
          refreshProfile();
          renderPeople();
          renderThread();
          refreshMentionMenu?.();
        }).finally(() => { directoryRequest = null; });
    }
    return directoryRequest;
  }

  async function selectHostedAudience(current) {
    try {
      await refreshDirectory();
      const others = hosted.members.map(row => row.subject).filter(id => id !== state.name);
      const label = id => hosted.members.filter(row => row.name === display(id)).length > 1
        ? display(id)+' · '+id : display(id);
      chooseAudience(current, others, false, createHostedChat, label);
    } catch (error) { setStatus(error.message); }
  }

  async function createHostedChat(audience) {
    try {
      const {session} = await live.json('/sessions', {display_name:'New chat', audience});
      tasks.set(session.session_id, session);
      await openLiveTask(session.session_id);
      input.focus();
    } catch (error) { setStatus(error.message); }
  }
  if (preview) {
    try {
      for (const [id, text] of JSON.parse(sessionStorage.getItem(storageKey + '.drafts') || '[]')) drafts.set(id, text);
      input.value = drafts.get(activeChat) || '';
    } catch {}
    preview.bind();
    window.addEventListener('pagehide', () => {
      drafts.set(activeChat, input.value);
      try { sessionStorage.setItem(storageKey + '.drafts', JSON.stringify([...drafts])); } catch {}
    });
    $('chat-audience').onclick = () => {
      const chat = localChat();
      const editable = Boolean(chat && !chat.messages.length);
      const members = preview.current.members || [...new Set([...sessions.values()].flatMap(view =>
        view.blocks.filter(block => block.role === 'User' && block.author).map(block => block.author)))];
      chooseAudience(chat?.audience, members.filter(name => name !== state.name), editable, readers => {
        if (editable) {
          chat.audience = readers;
          save(); renderHeader(); renderChats(); input.focus();
        } else newLocalChat(readers);
      });
    };
  }

  function setDate() {
    if (!root) return;
    const started = timestamp(root.session.created_at);
    $('date').dateTime = started.toISOString();
    $('date').textContent = dates.format(started);
  }

  function setStatus(text) {
    actionStatus = text;
    drawStatus();
  }

  function drawStatus() {
    if (!live) return;
    $('compose-status').textContent = [connectionStatus === 'Live' ? '' : connectionStatus, actionStatus].filter(Boolean).join(' · ');
    $('workspace-status').hidden = Boolean(selected) || !actionStatus;
    $('workspace-status').textContent = actionStatus;
  }

  $('stop-turn').onclick = async () => {
    const view = selected, turn = view?.activeTurn;
    if (!turn || view.stopping === turn) return;
    view.stopping = turn;
    drawActivity();
    try {
      await live.json('/sessions/' + view.session.session_id + '/cancel', {branch_id:view.branch, turn_id:turn, reason:'Stopped by operator'});
    } catch (error) {
      view.stopping = null;
      if (selected === view) { setStatus(error.message); drawActivity(); }
    }
  };
  function drawActivity() {
    const stop = $('stop-turn');
    stop.hidden = !(live && selected?.activeTurn && selected.streamStatus === 'Live');
    stop.disabled = Boolean(selected?.activeTurn && selected.stopping === selected.activeTurn);
    const status = selected?.streamStatus === 'Live' && selected.activity;
    const label = $('agent-activity');
    label.hidden = !status;
    if (label.textContent !== (status || '')) label.textContent = status || '';
  }

  function drawUsage(view) {
    const panel = $('session-usage'), usage = view?.usage;
    panel.hidden = !usage?.calls;
    if (panel.hidden) return;
    const seconds = ms => ms < 1000 ? Math.round(ms) + ' ms' :
      (ms / 1000).toLocaleString(undefined, {maximumFractionDigits:1}) + ' s';
    const tokens = usage.calls_without_usage === usage.calls ? 'Tokens unreported'
      : usage.tokens.toLocaleString() + (usage.calls_without_usage ? '+ tokens' : ' tokens');
    const cost = usage.unpriced_calls === usage.calls ? 'Cost unavailable' :
      '~' + new Intl.NumberFormat('en-US',{style:'currency',currency:'USD',maximumSignificantDigits:3}).format(usage.cost_usd) +
      (usage.unpriced_calls ? ' + unpriced calls' : '');
    panel.querySelector('summary').textContent = [tokens, cost, seconds(usage.turn_duration_ms) + ' in turns'].join(' · ');
    const details = [usage.calls + (usage.calls === 1 ? ' model call' : ' model calls'),
      seconds(usage.call_duration_ms / usage.calls) + ' average call duration', usage.models.join(', ')];
    if (usage.calls_without_usage) details.push(usage.calls_without_usage + ' calls without token counts');
    panel.querySelector('p').textContent = details.join(' · ');
  }
  function refreshUsage(view, delay = 0) {
    if (!live || !view) return;
    clearTimeout(view.usageTimer);
    view.usageTimer = setTimeout(async () => {
      if (selected !== view) return;
      const version = view.usageVersion = (view.usageVersion || 0) + 1;
      try {
        const usage = await live.json('/sessions/' + view.session.session_id + '/usage');
        if (version !== view.usageVersion) return;
        view.usage = usage;
        if (selected === view) drawUsage(view);
      } catch { /* History stays readable on servers predating the usage endpoint. */ }
    }, delay);
  }

  function drawModel() {
    const session = selected?.session;
    const button = $('change-model');
    button.hidden = !session || (!live && !session.model_id);
    if (button.hidden) return;
    const fallback = live?.connections.find(c => c.id === session.connection_id)?.default_model;
    const id = session.model_id || fallback || 'Model';
    const label = [id, session.provider_endpoint].filter(Boolean).join(' · ');
    button.textContent = [id.split('/').pop(), session.provider_endpoint].filter(Boolean).join(' · ') + ' ▾';
    const action = live ? 'Change model' : 'Browse recorded models';
    button.title = action + ' · ' + label;
    button.setAttribute('aria-label', action + ': ' + label);
  }

  function mergeWorkflow(nodes) {
    let added = false;
    for (const {session, active_branch_id:branch} of nodes) {
      const previous = sessions.get(session.session_id);
      if (previous) {
        previous.branch = branch;
        if (session.settings_revision_id >= previous.session.settings_revision_id) previous.session = session;
      } else {
        added = true;
        sessions.set(session.session_id, {session, branch, name:session.display_name || 'Agent',
          blocks:[], events:[], approvals:new Map(), tools:new Map(), dirty:false});
      }
    }
    return added;
  }

  async function openLiveTask(id) {
    if (root?.session.session_id === id) {
      if (selected !== root) select(id);
      if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
      return;
    }
    const version = ++switchingTask;
    try {
      const {inspection} = await live.json(`/sessions/${id}/workflow`);
      const access = hosted ? await live.json('/sessions/'+inspection.root_session_id+'/audience') : null;
      if (version !== switchingTask) return;
      $('delete-chat').hidden = !access?.can_delete;
      readers = access?.readers?.map(row => row.subject).filter(id => id !== state.name) ?? null;
      for (const controller of streams.values()) controller.abort();
      streams.clear();
      if (selected) drafts.set(selected.session.session_id, input.value);
      childRequests = [];
      sessions.clear();
      sessionPositions.clear();
      mergeWorkflow(inspection.nodes);
      activeChat = inspection.root_session_id;
      root = sessions.get(activeChat);
      selected = sessions.get(id) || root;
      endRename();
      $('open-viewer').hidden = false;
      $('open-viewer').href = '/viewer/?task='+encodeURIComponent(activeChat)+(hosted ? '&space='+encodeURIComponent(hosted.space) : '');
      void loadFiles();
      jumpTurn = null;
      setStatus('');
      const link = new URL(location.href);
      link.searchParams.set('task', activeChat);
      if (hosted) link.searchParams.set('space',hosted.space);
      history.replaceState(null, '', link);
      input.value = drafts.get(selected.session.session_id) || '';
      setSearch(false);

      $('summary').hidden = !root.session.objective;
      $('summary-body').replaceChildren(...(root.session.objective
        ? [prose(root.session.objective, '', root.session.objective, 'Read full summary')] : []));
      renderChats();
      renderSessionButtons();
      renderHeader();
      renderSession();
      if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
      else renderTrays();
      watchTask();
    } catch (error) {
      if (version === switchingTask) setStatus(error.message);
    }
  }

  async function refreshWorkflow(task = root) {
    if (!task) return;
    try {
      const {inspection} = await live.json(`/sessions/${task.session.session_id}/workflow`);
      if (task !== root) return;
      if (mergeWorkflow(inspection.nodes)) {
        renderSessionButtons();
        renderSession();
      }
      updateComposer();
    } catch (error) {
      if (task === root) setStatus(error.message);
    }
  }

  function watchTask() {
    const watching = new Set([root,selected]);
    for (const [view, controller] of streams) {
      if (watching.has(view)) continue;
      controller.abort();
      streams.delete(view);
      view.streamStatus = '';
    }
    connectionStatus = selected.streamStatus || 'Connecting…';
    drawStatus();
    for (const view of watching) {
      if (streams.has(view)) continue;
      const controller = new AbortController();
      streams.set(view, controller);
      const {signal} = controller;
      const receive = (event, historical = false) => {
        if (signal.aborted) return;
        view.cursor = event.seq_id;
        const type = kind(event);
        const payload = event.payload[type];
        if (!historical && selected === view && (type === 'CompletionFinished' || type === 'TurnFinished')) refreshUsage(view, 500);
        if (type === 'OperatorCommandRecorded' && payload.command_type === 'rename') {
          // The session record is authoritative, including when replaying historical commands.
          void syncChatNames();
          return;
        }
        if (type === 'SessionSettingsUpdated') {
          if (payload.settings_revision_id >= view.session.settings_revision_id) {
            Object.assign(view.session, {connection_id:payload.connection_id, model_id:payload.model_id, provider_endpoint:payload.provider_endpoint,
              settings_revision_id:payload.settings_revision_id});
            if (view === selected) drawModel();
          }
          return;
        }
        if (event.branch_id === view.branch) {
          if (type === 'TurnStarted') view.activeTurn = event.turn_id || payload.turn_id;
          if (type === 'TurnFinished' && view.activeTurn === (event.turn_id || payload.turn_id)) view.activeTurn = null;
          if (selected === view && (type === 'TurnStarted' || type === 'TurnFinished')) drawActivity();
          const status = agentActivity(view.activity || '', event);
          if (view.activity !== status) {
            view.activity = status;
            if (view === selected) drawActivity();
          }
        }
        if (type === 'CompletionChunk') {
          if (payload.deltas.some(d => d.Finished || d.OpenToolCall || d.AppendToolCallArguments)) view.events.push(event);
          const call = view.liveCall;
          view.partial = appendChunk(view.partial, event, call?.turn === event.turn_id && call.ordinal === payload.llm_call_ordinal ? call.model : undefined);
          if (!view.partial) return;
        } else if (!recordedTags.has(type)) return;
        else {
          view.events.push(event);
          view.dirty = true;
          if (type === 'CompletionRequested' && payload.llm_call_ordinal !== 0) {
            view.liveCall = {turn:event.turn_id, ordinal:payload.llm_call_ordinal, model:callModel(payload)};
          }
          if (type === 'MessageAppended' && payload.message.message_id === view.queuedMessage) {
            view.queuedMessage = null;
            if (view === selected) setStatus('');
          }
          if (type === 'SessionSpawned' && !sessions.has(payload.child_session_id)) void refreshWorkflow();
          if (type === 'TurnStarted' || type === 'TurnFinished' || type === 'CompletionRequested' || type === 'SessionError'
              || (type === 'MessageAppended' && payload.message.role === 'Assistant')) view.partial = null;
          if (type === 'ToolCallRequested') view.tools.set(payload.call_id, event);
          if (type === 'ToolApprovalRequested') view.approvals.set(payload.call_id, event);
          if (type === 'ToolApprovalResolved' || type === 'ToolExecutionFinished') view.approvals.delete(payload.call_id);
          if (type === 'ToolExecutionFinished') {
            if (!historical) { clearTimeout(fileTimer); fileTimer = setTimeout(loadFiles, 500); }
            view.tools.delete(payload.call_id);
            if (view.ask?.payload.ToolCallRequested.call_id === payload.call_id) view.ask = null;
          }
          if (type === 'TurnFinished') {
            view.ask = payload.status === 'awaiting_input' ? [...view.tools.values()].reverse().find(
              tool => tool.turn_id === event.turn_id && tool.payload.ToolCallRequested.tool_name === 'ask') : null;
          }
          if (type === 'TurnFinished' && !['awaiting_input', 'awaiting_approval'].includes(payload.status)) {
            for (const [id, approval] of view.approvals) {
              if (approval.turn_id === event.turn_id) view.approvals.delete(id);
            }
          }
        }
        if (needsRender) return;
        needsRender = true;
        requestAnimationFrame(() => {
          needsRender = false;
          const redraw = selected?.dirty;
          for (const candidate of new Set([root, selected])) {
            if (!candidate?.dirty) continue;
            candidate.blocks = conversation(candidate.events);
            candidate.dirty = false;
          }
          const follow = !$('search').value.trim() && nearLatest();
          renderPeople();
          if (redraw) renderThread();
          else renderPartial();
          if (jumpTurn) jumpToTurn();
          else if (follow && !$('inspector').open) thread.scrollTop = thread.scrollHeight;
          updateLatest();
        });
      };
      const statusChanged = status => {
        if (signal.aborted) return;
        view.streamStatus = status;
        if (view === selected) {
          connectionStatus = status;
          drawStatus();
          drawActivity();
        }
      };
      void (async () => {
        if (view.cursor == null) {
          try {
            const page = await live.json('/sessions/'+view.session.session_id+'/chat/history', undefined, signal);
            if (signal.aborted) return;
            for (const event of page.events) receive(event, true);
            view.cursor = page.cursor;
            view.older = page.older;
            if (!page.events.length && selected === view) renderThread();
          } catch {
            if (signal.aborted) return;
            // Older servers can still replay the canonical stream from the beginning.
          }
        }
        await live.watch(view.session.session_id, view.cursor, signal, receive, statusChanged);
      })();
    }
  }

  async function olderMessages(view) {
    if (view?.older == null || view.loadingOlder) return;
    view.loadingOlder = true;
    try {
      const page = await live.json('/sessions/'+view.session.session_id+'/chat/history?through='+view.older);
      if (sessions.get(view.session.session_id) !== view) return;
      view.older = page.older;
      view.historyError = false;
      view.events = [...page.events.filter(event => recordedTags.has(kind(event)) || kind(event) === 'CompletionChunk'), ...view.events];
      view.blocks = conversation(view.events);
      if (selected !== view) return;
      const anchor = [...thread.children].find(el => el.dataset.record && el.getBoundingClientRect().bottom >= thread.getBoundingClientRect().top);
      const top = anchor?.getBoundingClientRect().top;
      const wasSeeking = $('search').value.trim() && !matchRecord;
      renderPeople(); renderThread();
      const next = anchor && thread.querySelector('[data-record="'+CSS.escape(anchor.dataset.record)+'"]');
      if (next && !(wasSeeking && matchRecord)) thread.scrollTop += next.getBoundingClientRect().top - top;
      if (jumpTurn) jumpToTurn();
    } catch (error) {
      view.historyError = true;
      if (selected === view) { setStatus(error.message); renderThread(); }
      return;
    } finally { view.loadingOlder = false; }
    if (selected === view && (jumpTurn || $('search').value.trim())) void olderMessages(view);
  }
  const latest = $('jump-latest');
  const nearLatest = () => thread.scrollHeight - thread.scrollTop - thread.clientHeight < 40;
  function updateLatest() { latest.hidden = nearLatest(); }
  latest.onclick = () => {
    thread.scrollTop = thread.scrollHeight;
    thread.focus({preventScroll:true});
    updateLatest();
  };
  new ResizeObserver(updateLatest).observe(thread);
  thread.addEventListener('toggle', updateLatest, true);
  thread.addEventListener('scroll', () => {
    updateLatest();
    if (thread.scrollTop < 32 && thread.scrollHeight > thread.clientHeight && selected?.older != null) void olderMessages(selected);
  });

  async function operation(path, body) {
    try {
      await live.json(path, body);
      setStatus('');
    } catch (error) {
      setStatus(error.message);
    }
  }

  let actionsKey, inboxBusy = false, childRequests = [];
  async function refreshChildRequests() {
    if (!live || !root || selected !== root || sessions.size < 2 || document.hidden || inboxBusy) return;
    const target = root;
    inboxBusy = true;
    try {
      const events = await live.json('/sessions/' + target.session.session_id + '/approvals');
      if (root === target) {
        childRequests = events.filter(event => event.session_id !== target.session.session_id);
        renderLiveActions();
      }
    } catch (error) { if (root === target && error.status !== 401) setStatus(error.message); }
    finally { inboxBusy = false; }
  }
  function renderLiveActions() {
    const container = $('live-actions');
    const approvals = [...(selected?.approvals?.values() || [])].filter(event => event.branch_id === selected.branch);
    if (selected === root) approvals.push(...childRequests.filter(e => sessions.get(e.session_id)?.branch === e.branch_id));
    const ask = selected?.ask?.branch_id === selected?.branch ? selected?.ask : null;
    const key = approvals.map(event => event.event_id).concat(ask?.event_id || '').join();
    if (actionsKey === key) return;
    actionsKey = key;
    container.replaceChildren();
    container.hidden = !approvals.length && !ask;
    for (const event of approvals) {
      const {call_id, tool_name} = event.payload.ToolApprovalRequested;
      const sessionPath = `/sessions/${event.session_id}`;
      const approvingView = sessions.get(event.session_id);
      const call = approvingView.tools.get(call_id)?.payload.ToolCallRequested;
      const args = call?.arguments || event.payload.ToolApprovalRequested.snapshot?.redacted_arguments_preview;
      const row = element('div', null, 'live-action');
      const actions = element('div', null, 'action-buttons');
      const resolve = async (approved, automatic = false) => {
        actions.querySelectorAll('button').forEach(item => { item.disabled = true; });
        try {
          const options = new URLSearchParams();
          if (event.seq_id != null) options.set('request_seq', event.seq_id);
          if (automatic) options.set('automatic_for_chat', 'true');
          await live.json(`${sessionPath}/approve?${options}`, {call_id, tool_name, scope:'Once',
            decision:{[approved ? 'Approved' : 'Denied']:{decided_at:wireTime(),
              decided_by:state.name, scope:'Once', source:{kind:'human'}}}
          });
          childRequests = childRequests.filter(request => request.event_id !== event.event_id);
          renderLiveActions(); setStatus('');
        } catch (error) {
          setStatus(error.status === 404 ? 'This approval has already been resolved.' : error.message);
        } finally { actions.querySelectorAll('button').forEach(item => { item.disabled = false; }); }
      };
      actions.append(button('Approve once', () => resolve(true), 'control'), button(approvingView === selected ? 'Always approve in this chat' : 'Always approve for this agent', () => resolve(true,true), 'control'), button('Deny', () => resolve(false), 'control'));
      row.append(element('strong', `${approvingView === selected ? "Approval requested" : approvingView.name + " requests approval"} · ${tool_name}`));
      if (args) {
        const inspectCall = button('Tool request', () => inspect('Tool request', tool_name, pretty(args)), 'text-button');
        row.append(inspectCall);
      }
      row.append(actions);
      container.append(row);
    }
    if (ask) {
      const {call_id, arguments:args} = ask.payload.ToolCallRequested;
      const form = element('form', null, 'live-action');
      const answer = args.choices?.length ? element('select') : element('input');
      answer.required = true;
      answer.setAttribute('aria-label', args.question);
      for (const choice of args.choices || []) answer.append(element('option', choice));
      const submit = element('button', 'Answer', 'control');
      form.append(element('strong', args.question), answer, submit);
      form.onsubmit = event => {
        event.preventDefault();
        submit.disabled = true;
        void operation(`/sessions/${ask.session_id}/answer`, {call_id, response:answer.value})
          .finally(() => { submit.disabled = false; });
      };
      container.append(form);
    }
  }

  function openSetup(agent) {
    const form = $('setup-form');
    const dialog = $('setup-dialog');
    const submit = $('submit-setup');
    const branch = selected?.branch;
    const session = selected?.session;
    form.reset();
    $('setup-title').textContent = agent ? 'Add agent' : 'New chat';
    submit.textContent = agent ? 'Start agent' : 'Create chat';
    $('setup-error').textContent = '';
    $('directory-label').hidden = agent || Boolean(mode.project_root);
    $('setup-directory').hidden = agent || Boolean(mode.project_root);
    if (mode.project_root) $('setup-directory').value = mode.project_root;
    $('setup-directory').required = !agent;
    $('setup-objective').required = agent;
    const connections = $('setup-connection');
    const options = live.connections.map(connection => {
      const option = element('option', `${connection.id} · ${connection.default_model}`);
      option.value = connection.id;
      return option;
    });
    const single = live.connections.length === 1;
    $('setup-model').hidden = single || agent;
    document.querySelector('label[for="setup-model"]').hidden = single || agent;
    connections.hidden = single || agent;
    document.querySelector('label[for="setup-connection"]').hidden = single || agent;
    connections.required = !agent;
    connections.replaceChildren(...options);
    form.onsubmit = async event => {
      event.preventDefault();
      const display_name = $('setup-name').value.trim();
      const objective = $('setup-objective').value.trim();
      const connection_id = connections.value || null;
      const model_id = $('setup-model').value.trim() || null;
      if (agent && !objective) return;
      submit.disabled = true;
      $('setup-error').textContent = '';
      try {
        if (agent) {
          const task = root;
          await live.json(`/sessions/${session.session_id}/spawn`, {
            participant:state.name, parent_branch_id:branch, objective, display_name:display_name || null
          });
          await refreshWorkflow(task);
          if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
        } else {
          const {session:created} = await live.json('/sessions', {
            project_root:$('setup-directory').value.trim(), display_name:display_name || 'New chat', objective:objective || null,
            connection_id, model_id, approval_mode:'prompt'
          });
          tasks.set(created.session_id, created);
          await openLiveTask(created.session_id);
        }
        dialog.close();
      } catch (error) {
        $('setup-error').textContent = error.message;
      } finally {
        submit.disabled = false;
      }
    };
    dialog.showModal();
  }

  function renderPeople() {
    const names = hosted ? chatMembers().map(member => member.subject) : !live && !selected ? [state.name] : [...new Set([...sessions.values()].flatMap(view => view.blocks
      .filter(block => block.role === 'User' && block.author)
      .map(block => block.author)))];
    if (live && !names.includes(state.name)) names.push(state.name);
    const members = selected ? [...sessions.values()] : [];
    const key = JSON.stringify([names.map(id => [id, display(id)]), members.map(v => [v.session.session_id,v.name,v.session.model_id])]);
    if (key !== agentsKey) {
      agentsKey = key;
      people = names;
      $('humans').replaceChildren(...names.map(name => profileButton(name, live && name === state.name)));
      const roster = [...names, ...members.map(view => view === root ? 'Task agent' : view.name)];
      const visible = roster.slice(0, Math.max(1, Math.min(2, names.length)));
      const more = roster.length - visible.length;
      const summary = $('participants');
      const labels = element('span', null, 'participant-names');
      visible.forEach((name, index) => {
        if (index) labels.append(', ');
        labels.append(tint(element('span', display(name), 'speaker-name'), names.length ? 'person:' + name : 'agent:' + members[index].session.session_id));
      });
      summary.replaceChildren(visible.length ? labels : 'Participants');
      if (more) summary.append(element('span', '+' + more, 'participant-count'));
      summary.title = roster.map(display).join(', ');
      summary.setAttribute('aria-label', 'Task participants (' + roster.length + ')');
      $('agents').replaceChildren(...members.map(view => {
        const name = view === root ? 'Task agent' : view.name;
        const id = view.session.session_id;
        const item = button(null, () => { $('task-people').open = false; select(id); }, 'sidebar-item');
        item.append(avatar(name, 'agent:' + id), element('span', name));
        item.title = view.session.model_id || view.session.connection_id;
        item.dataset.id = id;
        return item;
      }));
    }
    for (const item of $('agents').children) {
      if (item.dataset.id === selected?.session.session_id) item.setAttribute('aria-current', 'true');
      else item.removeAttribute('aria-current');
    }
  }
  function avatar(name, identity = 'person:' + name) {
    const initials = display(name).trim().split(/\s+/).slice(0, 2).map(part => Array.from(part)[0]).join('').toUpperCase();
    const node = element('span', initials, 'avatar');
    node.setAttribute('aria-hidden', 'true');
    return tint(node, identity);
  }

  function openProfile(name, own) {
    $('profile-card').replaceChildren(avatar(name), element('strong', display(name)),
      element('span', hosted ? name : own ? 'Local profile' : live ? 'Collaborator' : 'Recorded participant', 'profile-role'));
    $('profile-form').hidden = !own || Boolean(hosted);
    $('signout').hidden = !(own && hosted);
    $('display-name').value = own ? state.name : '';
    $('profile-dialog').showModal();
  }

  function profileButton(name, own) {
    const node = button(null, () => { $('task-people').open = false; openProfile(name, own); }, 'sidebar-item');
    node.append(avatar(name));
    node.append(element('span', display(name)));
    node.setAttribute('aria-label', own ? 'Your profile' : `${name} profile`);
    node.setAttribute('aria-haspopup', 'dialog');
    node.title = name;
    return node;
  }

  function refreshProfile() {
    $('my-profile').replaceChildren(avatar(state.name));
    $('my-profile').title = state.name + ' · Your profile';
    $('my-profile').setAttribute('aria-label', 'Your profile');
  }
  $('my-profile').onclick = () => openProfile(state.name, true);
  $('profile-form').onsubmit = event => {
    event.preventDefault();
    const name = $('display-name').value.trim();
    if (!name) return;
    if (live && !validName(name)) {
      $('display-name').setCustomValidity('Use letters, numbers, spaces, dots, underscores or hyphens.');
      $('display-name').reportValidity();
      return;
    }
    state.name = name;
    if (live) {
      try { sessionStorage.setItem('belltower.workspace.participant', name); localStorage.setItem('belltower.workspace.participant', name); } catch {}
    }
    save();
    refreshProfile();
    renderPeople();
    $('profile-dialog').close();
  };
  $('display-name').oninput = () => $('display-name').setCustomValidity('');

  function applySettings() {
    $('enter-to-send').checked = state.enterToSend;
    $('show-timestamps').checked = state.timestamps;
    $('app').classList.toggle('hide-timestamps', !state.timestamps);
  }
  function modePath(view) { return '/sessions/'+view.session.session_id+'/approval-mode'; }
  function setApprovalMode(view, automatic) {
    return live.json(modePath(view), {branch_id:view.branch, participant:state.name, automatic});
  }
  $('settings').onclick = async () => {
    const view = selected;
    const setting = $('chat-approval-setting'), checkbox = $('chat-auto-approve');
    setting.hidden = true;
    $('settings-dialog').showModal();
    if (!live || !view) return;
    try {
      const enabled = await live.json(modePath(view));
      if (view !== selected) return;
      checkbox.checked = enabled;
      setting.hidden = false;
      checkbox.onchange = async () => {
        checkbox.disabled = true;
        try { checkbox.checked = await setApprovalMode(view, checkbox.checked); }
        catch (error) { checkbox.checked = !checkbox.checked; setStatus(error.message); }
        finally { checkbox.disabled = false; }
      };
    } catch (error) { setStatus(error.message); }
  };
  $('enter-to-send').onchange = () => { state.enterToSend = $('enter-to-send').checked; save(); };
  $('show-timestamps').onchange = () => {
    state.timestamps = $('show-timestamps').checked;
    applySettings();
    save();
  };

  const compactTrays = matchMedia('(max-width: 960px)');
  let sidebarOpen = !compactTrays.matches;
  let detailsOpen = !compactTrays.matches;

  const app = $('app');
  const chatTray = bindTray('sidebar', 'chat-divider', '--chat-width', 'chatWidth', 1, toggleSidebar);
  const fileTray = bindTray('details', 'file-divider', '--detail-width', 'fileWidth', -1, toggleDetails);

  function bindTray(id, handle, property, preference, direction, toggle) {
    const pane = $(id), divider = $(handle);
    const key = () => 'belltower.' + preference + (compactTrays.matches ? '.drawer' : '.pane');
    const sizes = new Map();
    for (const layout of ['drawer', 'pane']) {
      const name = 'belltower.' + preference + '.' + layout;
      try {
        const saved = Number(localStorage.getItem(name));
        if (saved > 0 && Number.isFinite(saved)) sizes.set(name, saved);
      } catch {}
    }

    function size(requested = sizes.get(key()), keepOther = false) {
      if (pane.hidden || !app.clientWidth) return;
      const left = direction === 1, compact = compactTrays.matches;
      const available = app.clientWidth - $('show-sidebar').parentElement.offsetWidth;
      const other = left ? $('details') : $('sidebar');
      let reserved = 0;
      if (!compact && !other.hidden) reserved = left && !keepOther ? 260 : other.offsetWidth;
      const max = Math.max(1, available - reserved - (compact ? 0 : 380));
      const min = Math.min(max, left ? 150 : compact ? 210 : 260);
      const initial = left ? (compact ? 240 : Math.min(227, Math.max(167, app.clientWidth * .15 - 43)))
        : (compact ? 320 : Math.min(580, Math.max(278, app.clientWidth * .30)));
      const width = Math.round(Math.max(min, Math.min(max, requested ?? initial)));
      app.style.setProperty(property, width + 'px');
      divider.setAttribute('aria-valuemin', min);
      divider.setAttribute('aria-valuemax', max);
      divider.setAttribute('aria-valuenow', width);
      divider.setAttribute('aria-valuetext', width + ' pixels');
      return width;
    }

    function save(width) {
      sizes.set(key(), width);
      try { localStorage.setItem(key(), String(width)); } catch {}
    }

    let grab;
    const proposed = x => grab.width + direction * (x - grab.x);
    divider.onpointerdown = event => {
      if (!event.isPrimary || event.button !== 0 || grab) return;
      grab = {x:event.clientX, width:pane.offsetWidth};
      divider.setPointerCapture(event.pointerId);
      divider.classList.add('dragging');
      app.classList.add('resizing');
    };
    divider.onpointermove = event => {
      if (grab && divider.hasPointerCapture(event.pointerId)) size(proposed(event.clientX), true);
    };
    divider.onpointerup = event => {
      if (!grab || !divider.hasPointerCapture(event.pointerId)) return;
      const target = proposed(event.clientX);
      const previous = grab.width;
      endDrag();
      if (target < 48) {
        save(previous);
        toggle(false);
      } else save(size(target, true));
    };
    function endDrag() {
      grab = null;
      divider.classList.remove('dragging');
      app.classList.remove('resizing');
    }
    divider.onlostpointercapture = () => {
      if (grab) size(grab.width, true);
      endDrag();
    };
    divider.onkeydown = event => {
      if (event.key === 'Home') { event.preventDefault(); toggle(false); return; }
      const width = pane.offsetWidth;
      const targets = {ArrowLeft: width - direction * 24, ArrowRight: width + direction * 24, End: Infinity};
      if (!Object.hasOwn(targets, event.key)) return;
      event.preventDefault();
      save(size(targets[event.key], true));
    };
    return size;
  }

  function sizeTrays() {
    chatTray();
    fileTray();
  }
  new ResizeObserver(sizeTrays).observe(app);

  function renderTrays() {
    const showDetails = live ? Boolean(root) : Boolean(workspace.files.length || (selected &&
      (workspace.summary || checks.length || workspace.hasArchive)));
    const rightVisible = showDetails && detailsOpen;
    const overlay = sidebarOpen && compactTrays.matches ? 'sidebar'
      : rightVisible && compactTrays.matches ? 'details' : '';
    $('app').classList.toggle('sidebar-open', sidebarOpen);
    $('app').classList.toggle('details-open', rightVisible);
    $('sidebar').hidden = !sidebarOpen;

    $('details').hidden = !rightVisible;
    sizeTrays();
    $('show-sidebar').title = sidebarOpen ? 'Close chat list' : 'Open chat list';
    $('show-sidebar').setAttribute('aria-label',$('show-sidebar').title);
    $('show-sidebar').setAttribute('aria-expanded', String(sidebarOpen));
    $('show-details').hidden = !showDetails;
    $('show-details').setAttribute('aria-expanded', String(rightVisible));
    $('tray-scrim').hidden = !overlay;
    $('workspace').inert = Boolean(overlay);
    $('sidebar').inert = overlay === 'details';
    $('details').inert = overlay === 'sidebar';
  }

  function toggleSidebar(open) {
    sidebarOpen = open;
    if (open && compactTrays.matches) detailsOpen = false;
    renderTrays();
    $('show-sidebar').focus();
  }

  function toggleDetails(open) {
    detailsOpen = open;
    if (open && compactTrays.matches) sidebarOpen = false;
    if (open && activePreview?.live) void refreshPreview(activePreview);
    else if (open && live) void loadFiles();
    renderTrays();
    $(open ? 'hide-details' : 'show-details').focus();
  }

  $('show-sidebar').onclick = () => toggleSidebar(!sidebarOpen);
  $('show-details').onclick = () => toggleDetails(!detailsOpen);
  $('hide-details').onclick = () => toggleDetails(false);
  compactTrays.onchange = () => {
    sidebarOpen = !compactTrays.matches;
    detailsOpen = !compactTrays.matches;
    renderTrays();
  };
  $('tray-scrim').onclick = () => {
    if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
    else toggleDetails(false);
  };
  $('app').addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    if ($('task-people').open) { $('task-people').open = false; $('participants').focus(); }
    else if (activePreview && $('details').contains(event.target)) { browser.browse(); $('browse-files').focus(); }
    else if (!$('tray-scrim').hidden) $('tray-scrim').click();
  });

  function localChat() {
    return state.chats.find(chat => chat.id === activeChat);
  }

  function renderChats() {
    const list = live
      ? [...tasks.values()].map(task => ({id:task.session_id, title:task.display_name || 'Task'}))
      : [...(root ? [{id:workspace.root, title:root.name}] : []), ...state.chats];
    const restoreFocus = $('chats').contains(document.activeElement);
    $('chats').replaceChildren(...list.map(chat => {
      const item = button(chat.title, () => live ? openLiveTask(chat.id) : openChat(chat.id), 'sidebar-item chat-item');
      item.title = !live && chat.audience ? chat.title + ' · ' + audienceLabel(chat.audience) : chat.title;
      if (chat.id === activeChat) item.setAttribute('aria-current', 'page');
      return item;
    }));
    if (restoreFocus) $('chats').querySelector('[aria-current="page"]')?.focus();
  }

  function renderHeader() {
    const chat = live ? null : localChat();
    $('title').textContent = chat?.title || root?.name || 'Chats';
    $('recording').hidden = Boolean(live || chat);
    $('audience-line').hidden = !(preview || hosted);
    if (hosted) $('chat-audience').textContent = audienceLabel(readers?.map(display));
    if (preview) {
      const audience = $('chat-audience');
      audience.textContent = audienceLabel(chat?.audience);
      audience.title = 'Chat audience · ' + preview.current.name;
      audience.setAttribute('aria-label', 'Chat audience: ' + audience.textContent);
      $('summary').hidden = !selected || !workspace.summary;
      $('checks-panel').hidden = !selected || !checks.length;
      $('archive').hidden = !selected || !workspace.hasArchive;
    }
    $('share-task').hidden = !(live && root);
    const exportButton = $('export-session');
    exportButton.hidden = !(live && root);
    const exported = exportedChats.has(root?.session.session_id);
    exportButton.title = exported ? 'Export task trace again' : 'Export task trace';
    exportButton.setAttribute('aria-label', exported ? 'Export task trace again' : 'Export task trace');
    $('rename-chat').hidden = !(live && root) || !$('rename-form').hidden;
    $('add-agent').hidden = !(live && selected?.branch);

  }

  function openChat(id, focusInput = false) {
    drafts.set(activeChat, input.value);
    if (selected) sessionPositions.set(selected.session.session_id, thread.scrollTop);
    activeChat = id;
    state.lastChat = id;
    save();
    selected = id === workspace.root ? root : null;
    input.value = drafts.get(id) || '';
    updateComposer();
    setSearch(false);
    renderChats();
    renderHeader();
    renderSession();
    if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
    else renderTrays();
    thread.scrollTop = selected ? (sessionPositions.get(id) ?? thread.scrollHeight) : thread.scrollHeight;
    if (focusInput) input.focus();
  }

  $('new-chat').onclick = () => {
    if (hosted) {
      return selectHostedAudience(null);
    }
    if (live && mode.project_root && live.connections.length === 1) {
      const create = $('new-chat');
      if (create.disabled) return;
      create.disabled = true;
      live.json('/sessions', {project_root:mode.project_root, connection_id:live.connections[0].id,
        display_name:'New chat', approval_mode:'prompt'}).then(async ({session}) => {
          tasks.set(session.session_id, session);
          await openLiveTask(session.session_id);
          input.focus();
        }).catch(error => setStatus(error.message)).finally(() => { create.disabled = false; });
      return;
    }
    if (live) return openSetup(false);
    newLocalChat(null);
  };

  function newLocalChat(audience) {
    let chat = state.chats.find(item => !item.messages.length && !drafts.get(item.id)
      && JSON.stringify(item.audience ?? null) === JSON.stringify(audience));
    if (!chat) {
      chat = {id:messageId(), title:'New chat', messages:[], audience};
      state.chats.unshift(chat);
      save();
    }
    openChat(chat.id, true);
  }

  function setSearch(open) {
    $('search-bar').hidden = !open;
    $('show-search').setAttribute('aria-expanded', String(open));
    if (open) $('search').focus();
    else { $('search').value = ''; matchRecord = null; }
  }
  $('show-search').onclick = () => {
    const filtered = Boolean($('search').value.trim());
    setSearch($('search-bar').hidden);
    if (filtered) renderThread();
  };
  function moveMatch(direction) {
    const rows = [...thread.querySelectorAll('[data-match]')];
    if (!rows.length) return;
    const here = rows.findIndex(row => row.dataset.record === matchRecord);
    const index = (here + direction + rows.length) % rows.length;
    matchRecord = rows[index].dataset.record;
    showMatch(rows, true);
  }
  $('previous-match').onclick = () => moveMatch(-1);
  $('next-match').onclick = () => moveMatch(1);
  $('search').addEventListener('keydown', event => {
    if (event.key === 'Enter') {
      event.preventDefault();
      moveMatch(event.shiftKey ? -1 : 1);
    } else if (event.key === 'Escape') {
      $('show-search').click();
      $('show-search').focus();
    }
  });

  function chatMentions() {
    const members = hosted?.members ?? people;
    if (mentionDirectory !== members || mentionAudience !== readers) {
      const visible = hosted ? chatMembers()
        : people.map(name => ({name,subject:name}));
      cachedMentions = mentionOptions(visible);
      mentionDirectory = members;
      mentionAudience = readers;
    }
    return cachedMentions;
  }

  function updateComposer() {
    const attachment = imageDrafts.get(selected?.session.session_id);
    $('attach-image').hidden = !live || !selected?.branch;
    $('remove-image').hidden = !attachment;
    if (attachment) {
      $('remove-image').textContent = attachment.name + ' ×';
      $('remove-image').setAttribute('aria-label','Remove ' + attachment.name);
    }
    $('send-message').disabled = (!input.value.trim() && !attachment) || (live && (!selected?.branch || sending));
  }
  $('attach-image').onclick = () => $('image-file').click();
  $('image-file').onchange = async event => {
    const file = event.target.files[0], id = selected?.session.session_id;
    event.target.value = '';
    if (!file || !id) return;
    try {
      const image = await imageInput(file);
      imageDrafts.set(id,{name:file.name,image});
      if (id === selected?.session.session_id) updateComposer();
    } catch (error) { setStatus(error.message); }
  };
  $('remove-image').onclick = () => {
    imageDrafts.delete(selected?.session.session_id); updateComposer(); input.focus();
  };
  input.addEventListener('input', updateComposer);
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && state.enterToSend) {
      event.preventDefault();
      $('composer').requestSubmit();
    }
  });
  $('composer').onsubmit = async event => {
    event.preventDefault();
    const text = input.value.trim();
    const attachment = imageDrafts.get(selected?.session.session_id);
    if (!text && !attachment) return;
    if (live) {
      const view = selected;
      if (!view?.branch || sending) return;
      const parts = mentionParts(text,chatMentions());
      const outgoing = parts.map(part => part.target?.token ?? part.text).join('');
      const chat = !mentionsAgent(outgoing) && addressesPerson(parts);
      const participant = state.name;
      const branch = view.branch;
      // A lost acknowledgement must not duplicate a retried team message.
      const pending = view.pendingPost;
      const id = chat && pending?.text === text && pending.attachment === attachment && pending.participant === participant
        && pending.branch === branch ? pending.id : messageId();
      if (chat) view.pendingPost = {text, attachment, participant, branch, id};
      sending = true;
      updateComposer();
      try {
        const session = `/sessions/${view.session.session_id}`;
        const result = chat
          ? await live.json(session + '/chat', {branch_id:branch, message_id:id, participant, text:outgoing, ...(attachment ? {images:[attachment.image]} : {})})
          : await live.json(session + '/message', {branch_id:branch,
            message:{role:'User', message_id:id, created_at:wireTime(), participant, parts:[...(outgoing ? [{Text:{text:outgoing}}] : []), ...(attachment ? [{Image:{image:attachment.image}}] : [])]}});
        if (chat) view.pendingPost = null;
        if (imageDrafts.get(view.session.session_id) === attachment) imageDrafts.delete(view.session.session_id);
        drafts.delete(view.session.session_id);
        if (selected === view && input.value.trim() === text) input.value = '';
        const queued = result.outcome === 'queued' &&
          !view.events.some(event => event.payload.MessageAppended?.message.message_id === id);
        if (queued) view.queuedMessage = id;
        if (selected === view) setStatus(queued ? 'Queued for the next model call' : '');
      } catch (error) {
        setStatus(error.message);
      } finally {
        sending = false;
        updateComposer();
      }
      return;
    }
    if (selected && selected !== root) return;
    const message = {text, author:state.name, occurred_at:new Date().toISOString()};
    const chat = localChat();
    if (chat) {
      if (!chat.messages.length) {
        const title = text.replace(/\s+/g, ' ');
        chat.title = title.length > 38 ? `${title.slice(0, 38).trimEnd()}…` : title;
      }
      chat.messages.push(message);
    } else {
      state.replies.push(message);
    }
    input.value = '';
    drafts.delete(activeChat);
    updateComposer();
    save();
    setSearch(false);
    renderChats();
    renderHeader();
    renderThread();
    thread.scrollTop = thread.scrollHeight;
    input.focus();
  };

  function select(id, turn) {
    if (selected) sessionPositions.set(selected.session.session_id, thread.scrollTop);
    const next = sessions.get(id);
    if (!next) return;
    if (live && selected) drafts.set(selected.session.session_id, input.value);
    selected = next;
    if (live) {
      input.value = drafts.get(id) || '';
      setStatus('');
    }
    jumpTurn = turn;
    setSearch(false);
    renderSession();
    if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
    if (live) watchTask();
    if (turn) jumpToTurn();
    else thread.scrollTop = sessionPositions.get(id) ?? thread.scrollHeight;
  }

  function jumpToTurn() {
    const target = thread.querySelector(`[data-turn="${CSS.escape(jumpTurn)}"]`);
    if (!target) { if (selected?.older != null) void olderMessages(selected); return; }
    target.scrollIntoView({block:'start'});
    jumpTurn = null;
  }

  function renderBlock(block, query) {
    const {event} = block;
    if (block.type === 'activity') return renderActivity(block, query, live);
    if (block.type === 'reasoning') return reasoningDetails(event, block.text, query, true, block.summary);
    if (block.type === 'turn') {
      const node = element('div', null, 'turn');
      node.dataset.turn = block.turn;
      const label = turnLabels[block.source];
      if (label) node.append(element('p', label, 'turn-label'));
      return node;
    }
    if (block.type === 'finish') {
      if (block.status === 'completed') return document.createDocumentFragment();
      const label = {awaiting_approval:'Waiting for approval',
        awaiting_input:'Waiting for input', failed:'Turn failed', cancelled:'Turn cancelled'}[block.status] || block.status;
      const node = element('p', null, 'finish');
      node.append(document.createTextNode(`${label} · `), time(event));
      return node;
    }
    if (block.type === 'child') {
      const child = sessions.get(block.session);
      const node = element('div', null, 'child-link');
      const actor = event.attributes?.['belltower.spawn.actor'];
      node.append(element('span', actor?.participant ? `${actor.participant} added` : '↳'));
      if (child) {
        const jump = button(child.name, () => select(block.session), 'jump');
        jump.title = block.text;
        node.append(tint(jump, 'agent:' + block.session));
      } else node.append(element('span', 'Child session unavailable'));
      node.append(time(event));
      return node;
    }
    if (block.type === 'failure') {
      const node = element('div', null, 'notice');
      node.append(element('span', block.text), time(event), evidence(event, 'Call outcome'));
      if (live) {
        const ordinal = event.payload.CompletionFinished.llm_call_ordinal;
        const show = async before => {
          const path = `/sessions/${event.session_id}/branches/${event.branch_id}/turns/${event.turn_id}/raw_chunks/page?llm_call_ordinal=${ordinal}&limit=20`;
          try {
            const page = await live.json(path + (before == null ? '' : `&before_chunk_id=${before}`));
            inspect('Provider evidence', `Call ${ordinal} · original chunks`, pretty(page.chunks));
            if (page.has_more_before) $('inspector-body').prepend(button('Earlier chunks', () => show(page.oldest_chunk_id), 'evidence'));
          } catch (error) { setStatus(error.message); }
        };
        node.append(button('Provider evidence', () => show(null), 'evidence'));
      }
      return node;
    }
    if (block.type === 'notice') {
      const node = element('div', null, 'notice');
      const detail = evidence(event, block.text);
      detail.replaceChildren();
      highlight(detail, block.text, query);
      if (block.author) tint(detail, 'person:' + block.author);
      node.append(detail, time(event));
      if (block.resolution) node.append(evidence(block.resolution, 'Delivery'));
      if (live && block.canDispatch) node.append(button('Send queued message', async () => {
        try { await live.json(`/sessions/${event.session_id}/queue/${event.event_id}/dispatch`, {}); }
        catch (error) { setStatus(error.message); }
      }, 'jump'));
      return node;
    }
    if (block.type === 'handoff') {
      const sender = sessions.get(block.session);
      const node = tint(element('article', null, 'message review'), 'agent:' + block.session);
      const meta = element('header', null, 'message-meta');
      meta.append(sender
        ? button(sender === root ? 'Task agent' : sender.name, () => select(block.session, block.turn), 'review-link')
        : element('strong', 'Agent'), time(event));
      node.append(meta, block.report ? prose(block.text, query, reportExcerpt(block.text), 'Read full report')
        : prose(block.text, query), evidence(event, block.report ? 'Report evidence' : 'Message evidence'));
      return node;
    }
    const user = block.role === 'User';
    const author = block.author || (user ? 'Participant' : (selected === root ? 'Task agent' : selected.name));
    const alignment = block.local || block.author === (live ? state.name : firstSpeaker) ? ' initiating-speaker' : '';
    const node = element('article', null, `message ${user ? `user${alignment}` : 'assistant'}`);
    tint(node, user ? 'person:' + author : 'agent:' + selected.session.session_id);
    const meta = element('header', null, 'message-meta');
    const name = element('strong');
    highlight(name, user ? display(author) : author, query);
    meta.append(name, time(event));
    if (block.model) meta.append(element('span', block.model, 'reply-model'));
    const body = element('div', null, 'bubble');
    body.append(live ? messageText(block.text, query, 'message-body', user ? chatMentions() : undefined)
      : prose(block.text, query));
    imagePreviews(body,block.images,event.session_id,live);
    if (user && live && mentionParts(block.text,chatMentions()).some(part => part.target?.subject === state.name)) {
      node.classList.add('mentioned-you');
    }
    node.append(meta, body);
    return node;
  }

  function searchable(block, query) {
    if (!query) return true;
    if (block.type === 'activity') {
      return block.items.some(item => activityMatches(item, query));
    }
    if (live && block.role === 'User' && mentionParts(block.text,chatMentions()).some(part => part.target?.name.toLowerCase().includes(query))) return true;
    return [block.text, block.author, block.model, block.author && display(block.author), sessions.get(block.session)?.name].some(text => text?.toLowerCase().includes(query));
  }

  function showMatch(rows, scroll) {
    const query = $('search').value.trim();
    let index = rows.findIndex(row => row.dataset.record === matchRecord);
    if (index < 0) index = rows.length - 1;
    for (const row of rows) row.classList.remove('current-match');
    const target = rows[index];
    matchRecord = target?.dataset.record;
    if (target) {
      target.classList.add('current-match');
      if (scroll) target.scrollIntoView({block:'center'});
    }
    const more = selected?.older != null;
    const count = rows.length ? (index + 1) + ' of ' + rows.length : 'No matches';
    $('matches').textContent = query ? count + (more ? selected?.historyError ? ' · earlier history unavailable' : ' · searching earlier messages…' : '') : '';
    for (const id of ['previous-match','next-match']) {
      $(id).hidden = !query;
      $(id).disabled = rows.length < 2;
    }
  }

  function renderThread() {
    const query = $('search').value.trim().toLowerCase();
    const recorded = selected?.blocks || [];
    const messages = live ? [] : (selected && selected === root ? state.replies : (localChat()?.messages || []));
    const local = messages.map(message => ({...message, local:true, role:'User', event:message}));
    const disclosure = new Map();
    if (live && !query && !thread.dataset.searching) {
      for (const block of thread.children) {
        if (block.dataset.record) disclosure.set(block.dataset.record, {open:block.open,
          nested:[...block.querySelectorAll('details')].map(item => item.open)});
      }
    }
    thread.dataset.searching = query;
    const matches = [];
    function entry(block, index) {
      const match = query && searchable(block, query);
      const node = renderBlock(block, match ? query : '');
      if (!node.dataset) return node;
      node.dataset.record = block.local ? 'local:' + index : block.type === 'reasoning' ?
        reasoningKey(block.event, block.ordinal, block.summary) : block.type + ':' + block.event.event_id;
      if (match) { node.dataset.match = ''; matches.push(node); }
      const previous = disclosure.get(node.dataset.record);
      if (previous) {
        if (node.localName === 'details') node.open = previous.open;
        [...node.querySelectorAll('details')].forEach((item, i) => { item.open = Boolean(previous.nested[i]); });
      }
      return node;
    }
    thread.replaceChildren(...recorded.map(entry));
    if (live && selected?.older != null) thread.prepend(button('Earlier messages', () => olderMessages(selected), 'text-button'));
    if (selected && selected === root && local.length) thread.append(element('p', 'Local messages', 'turn-label'));
    thread.append(...local.map(entry));
    renderPartial(disclosure);
    if (!recorded.length && !local.length && !selected?.partial) thread.append(element('p',
      live && !root ? 'Open a chat or start one.' : 'No messages yet.', 'empty'));
    showMatch(matches, Boolean(query && !matchRecord));
    if (live) renderLiveActions();
    updateLatest();
  }

  function renderPartial(disclosure) {
    const partial = selected?.partial;
    let reply = thread.querySelector('[data-streaming]');
    if (!partial) {
      thread.querySelectorAll('[data-stream-reasoning]').forEach(node => node.remove());
      reply?.remove();
      return;
    }
    thread.querySelector('.empty')?.remove();
    for (const kind of ['reasoning', 'summary']) {
      let reasoning = thread.querySelector('[data-stream-reasoning="' + kind + '"]');
      if (!partial[kind]) { reasoning?.remove(); continue; }
      if (!reasoning) {
        reasoning = reasoningDetails(partial.event, '', '', false, kind === 'summary');
        reasoning.dataset.streamReasoning = kind;
        reasoning.dataset.record = reasoningKey(partial.event, partial.ordinal, kind === 'summary');
        reasoning.open = disclosure?.get(reasoning.dataset.record)?.open || false;
        thread.insertBefore(reasoning, reply);
      }
      const text = reasoning.querySelector('pre').firstChild;
      if (text.length < partial[kind].length) text.appendData(partial[kind].slice(text.length));
    }
    if (partial.text) {
      if (!reply) {
        reply = renderBlock({...partial, text:''}, '');
        reply.querySelector('.message-body').replaceChildren(document.createTextNode(''));
        reply.dataset.streaming = '';
        thread.append(reply);
      }
      const text = reply.querySelector('.message-body').firstChild;
      if (text.length < partial.text.length) text.appendData(partial.text.slice(text.length));
    }
  }

  function renderSession() {
    drawUsage(selected);
    refreshUsage(selected);
    const record = selected?.session;
    const readOnly = Boolean(!live && selected && selected !== root);
    $('session-header').hidden = !selected || sessions.size < 2;
    $('composer').hidden = Boolean(live && !selected);
    $('composer').classList.toggle('read-only', readOnly);
    for (const control of [input, $('send-message'), $('compose-status')]) control.hidden = readOnly;
    drawModel();
    if (live) drawActivity();
    const parent = record?.parent_session_id;
    $('back').hidden = !parent;
    $('back').onclick = parent ? () => select(parent, record.parent_turn_id) : null;
    for (const item of $('sessions').children) {
      item.setAttribute('aria-current', String(item.dataset.id === record?.session_id));
    }
    if (live) {
      $('add-agent').hidden = !selected?.branch;
      updateComposer();
    }
    renderPeople();
    renderThread();
  }

  function renderSessionButtons() {
    $('sessions').replaceChildren(...[...sessions.values()].map(view => {
      const id = view.session.session_id;
      const item = button(view === root ? 'Main chat' : view.name, () => select(id), 'session');
      item.dataset.id = id;
      return tint(item, 'agent:' + id);
    }));
  }
  $('close-model').onclick = () => $('model-dialog').close();
  let modelRequest = 0;
  $('change-model').onclick = async () => {
    const request = ++modelRequest;
    const view = selected;
    if (!view) return;
    const dialog = $('model-dialog');
    const search = $('model-search');
    const list = $('model-list');
    const choice = $('model-choice');
    const details = $('model-endpoints');
    const back = $('back-models');
    const title = $('model-title');
    const automatic = $('automatic-route');
    const status = $('endpoint-status');
    const table = $('endpoint-table');
    const error = $('model-error');
    const branch = view.branch;
    const connection = view.session.connection_id;
    const active = () => request === modelRequest && dialog.open && selected === view && view.branch === branch;
    let current, hasProviders, saving = false, lookup;
    const cache = new Map();
    let fromRow;
    function showModelList() {
      lookup?.abort();
      choice.hidden = false;
      back.hidden = details.hidden = true;
      title.textContent = live ? 'Change model' : 'Recorded models';
      error.textContent = '';
      (fromRow?.isConnected ? fromRow : search).focus();
    }
    async function apply(option, tag = null) {
      if (!active() || saving) return;
      if (!live) {
        dialog.close();
        if (option.value !== view.session.session_id) select(option.value);
        return;
      }
      saving = true;
      try {
        const {session} = await live.json('/sessions/' + view.session.session_id, {
          branch_id:branch, connection_id:connection, model_id:option.value,
          provider_endpoint:tag, reset_model_to_default:false
        });
        if (session.settings_revision_id >= view.session.settings_revision_id) view.session = session;
        if (active()) { drawModel(); dialog.close(); }
      } catch (e) { if (active()) error.textContent = e.message; }
      finally { saving = false; }
    }
    async function providerPage(option, row) {
      if (saving) return;
      fromRow = row;
      lookup?.abort();
      const controller = new AbortController();
      lookup = controller;
      choice.hidden = true;
      back.hidden = details.hidden = false;
      title.textContent = option.label;
      error.textContent = '';
      table.replaceChildren();
      $('endpoint-prices').textContent = '';
      const currentTag = option.value === current ? view.session.provider_endpoint : null;
      automatic.setAttribute('aria-current', String(!currentTag));
      automatic.onclick = () => apply(option);
      automatic.focus();
      status.textContent = 'Loading providers…';
      try {
        let routes = cache.get(option.value);
        if (!routes) {
          const path = '/models/connections/' + encodeURIComponent(connection) + '/endpoints?';
          const data = await live.json(path + new URLSearchParams({model:option.value}), undefined, controller.signal);
          if (!active() || controller.signal.aborted) return;
          routes = data.endpoints;
          cache.set(option.value, routes);
        }
        status.textContent = routes.length ? '' : 'OpenRouter lists no endpoints for this model ID.';
        if (currentTag && !routes.some(r => r.tag === currentTag)) status.textContent = 'Current endpoint is no longer listed: ' + currentTag;
        if (routes.length) {
          $('endpoint-prices').textContent = 'Listed input ' + rateRange(routes,'input_usd_per_token') + ' · output ' + rateRange(routes,'output_usd_per_token');
          table.append(endpointTable(routes, option, currentTag, tag => apply(option, tag)));
        }
      } catch (e) {
        if (!active() || controller.signal.aborted) return;
        status.textContent = 'Could not load providers. ';
        status.append(button('Retry', () => providerPage(option, row), 'text-button'));
      }
    }
    dialog.onclose = () => lookup?.abort();
    back.onclick = () => { if (!saving) showModelList(); };
    search.value = '';
    search.oninput = search.onkeydown = null;
    list.replaceChildren();
    showModelList();
    error.textContent = 'Loading models…';
    dialog.showModal();
    search.focus();
    try {
      let options;
      if (live) {
        const inventory = await live.catalog(connection);
        if (!active()) return;
        const {models, default_model, provider} = inventory.connections[0];
        hasProviders = provider === 'openrouter';
        current = view.session.model_id || default_model;
        const byId = new Map(models.map(model => [model.model_id, model.details]));
        options = [...new Set([current, ...byId.keys()].filter(Boolean))].map(id => ({
          value:id, label:id, details:byId.get(id), features:modelFeatures(byId.get(id))
        }));
      } else {
        current = view.session.session_id;
        options = [...sessions.values()].filter(v => v.session.model_id).map(v => ({
          value:v.session.session_id, label:v.session.model_id + ' · ' + (v === root ? 'Main chat' : v.name)
        }));
      }
      const prices = options.some(option => option.details);
      $('model-label').textContent = prices ? 'USD per million tokens' : '';
      list.classList.toggle('with-prices', prices);
      const columns = [['Model', o => o.label], ['Input', o => fixedRate(o.details?.input_usd_per_token)], ['Output', o => fixedRate(o.details?.output_usd_per_token)]];
      let sortColumn, descending;
      function filterModels() {
        const words = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
        const matching = options.filter(option => words.every(word =>
          (option.label + ' ' + (option.features || '')).toLowerCase().includes(word)));
        const rows = sortedRows(matching, sortColumn?.[1], descending).map(option => {
          const row = button('', () => hasProviders ? providerPage(option, row) : apply(option), 'model-row');
          if (option.value === current) row.setAttribute('aria-current', 'true');
          const name = element('span', option.label, 'model-name');
          const features = option.details && !option.details.reasoning
            ? [option.features, 'Reasoning unlisted'].filter(Boolean).join(' · ') : option.features;
          if (features) name.append(element('small', features));
          row.append(name);
          if (prices) {
            for (const [label,rate] of [['Input',option.details?.input_usd_per_token],['Output',option.details?.output_usd_per_token]]) {
              const price = element('span',modelRate(rate),'model-price');
              price.setAttribute('aria-label',label + ': ' + (price.textContent === '—' ? 'rate unavailable' : price.textContent + ' per million tokens'));
              row.append(price);
            }
          }
          return row;
        });
        list.replaceChildren();
        if (prices && rows.length) {
          const header = element('div',null,'model-columns');
          columns.forEach((column, index) => {
            const active = column === sortColumn;
            const toggle = button(column[0] + (active ? descending ? ' ↓' : ' ↑' : ''), () => {
              descending = column === sortColumn && !descending;
              sortColumn = column;
              filterModels();
              list.querySelectorAll('.sort-column')[index].focus();
            }, 'sort-column');
            toggle.setAttribute('aria-label','Sort by ' + column[0] + (active ? descending ? ', descending' : ', ascending' : ''));
            header.append(toggle);
          });
          list.append(header);
        }
        list.append(...rows);
        error.textContent = rows.length ? '' : 'No matching models';
      }
      search.oninput = filterModels;
      search.onkeydown = event => {
        if (event.key === 'ArrowDown' || event.key === 'Enter') {
          event.preventDefault();
          const first = list.querySelector('.model-row');
          if (event.key === 'Enter') first?.click(); else first?.focus();
        }
      };
      filterModels();
    } catch (e) { if (active()) error.textContent = e.message; }
  };
  document.addEventListener('pointerdown',event => {
    if (!$('task-people').contains(event.target)) $('task-people').open = false;
  });
  setDate();
  renderSessionButtons();
  $('search').addEventListener('input', () => {
    matchRecord = null;
    renderThread();
    if ($('search').value.trim() && selected?.older != null) void olderMessages(selected);
  });
  refreshProfile();
  applySettings();
  renderChats();
  renderHeader();
  renderSession();
  renderTrays();

  $('summary').hidden = !selected || !workspace.summary;
  if (workspace.summary) $('summary-body').append(prose(workspace.summary, '', workspace.summary, 'Read full summary'));
  $('archive').hidden = !selected || !workspace.hasArchive;
  $('checks-panel').hidden = !selected || !checks.length;
  if (checks.length) {
    const passed = checks.filter(check => check.metrics.length && check.metrics.every(m => m.expected === m.observed)).length;
    $('verification').textContent = `${passed}/${checks.length} passed`;
    $('verification').classList.toggle('failed', passed < checks.length);
    const switches = element('div', null, 'check-tabs');
    const table = element('table', null, 'metric-table');
    switches.setAttribute('aria-label', 'Verification fixture');
    const switchesByIndex = checks.map((check, index) => button(check.name, () => setCheck(index)));
    switches.append(...switchesByIndex);
    $('checks').append(switches, table);
    function setCheck(index) {
      const check = checks[index];
      switchesByIndex.forEach((node, i) => node.setAttribute('aria-pressed', String(i === index)));
      const head = element('thead');
      const header = element('tr');
      for (const label of ['Measurement', 'Expected', 'Observed']) {
        const th = element('th', label);
        th.scope = 'col';
        header.append(th);
      }
      head.append(header);
      const body = element('tbody');
      for (const metric of check.metrics) {
        const row = element('tr');
        const name = element('th', metric.label);
        name.scope = 'row';
        row.append(name, element('td', metric.expected), element('td', metric.observed, metric.observed === metric.expected ? '' : 'different'));
        body.append(row);
      }
      table.setAttribute('aria-label', check.name);
      table.replaceChildren(head, body);
    }
    setCheck(0);
  }

  $('files-panel').hidden = !workspace.files.length;
  if (!live) {
    $('files-title').textContent = 'Files shared across chats';
    browser.open('');
    updateComposer();
  }
  if (live) {
    const scope = $('workspace-scope');
    scope.hidden = false;
    const picker = $('file-input'), upload = $('upload-file');
    upload.onclick = () => picker.click();
    picker.onchange = async () => {
      const file = picker.files[0], target = root;
      picker.value = '';
      if (!target || !file) return;
      const uploadFolder = folder;
      const notify = text => {
        if (root === target && folder === uploadFolder) $('file-status').textContent = fileNotice = text;
      };
      if (file.size > 8 * 1024 * 1024) { notify('Uploads are limited to 8 MiB.'); return; }
      upload.disabled = true; upload.textContent = 'Uploading…';
      try {
        await live.upload(fileUrl(target.session.session_id,(folder ? folder+'/' : '')+file.name),file);
        await loadFiles(true);
        notify('Uploaded '+file.name);
      } catch (error) { notify(error.message); }
      finally { upload.disabled = false; upload.textContent = 'Upload'; }
    };
    const refreshFiles = () => {
      if (document.hidden || $('details').hidden) return;
      if (activePreview?.live) void refreshPreview(activePreview);
      else if (detailsOpen) void loadFiles();
    };
    setInterval(refreshFiles,5000);
    setInterval(refreshChildRequests,3000);
    document.addEventListener('visibilitychange',refreshFiles);
    $('shared-files-title').textContent = mode.project_root ? 'Files shared across chats' : 'Project files';
    scope.querySelector('code').textContent = mode.project_root || '';
    scope.title = mode.project_root ? 'Every chat can access everything in this directory. Open a folder to browse its files.' : 'Everyone here can access these chats.';
    $('chats-title').textContent = 'Shared chats';
    input.placeholder = 'Ask the agent, or @mention a teammate…';
    const warmCatalog = () => {
      const connection = selected?.session.connection_id || live.connections[0]?.id;
      if (connection && !document.hidden) Promise.resolve(live.catalog(connection)).catch(() => {});
    };
    warmCatalog();
    setInterval(warmCatalog, 300_000);
    $('mention-agent').hidden = false;
    refreshMentionMenu = bindMentions(input, $('mention-agent'), $('mention-options'), chatMentions, updateComposer);
    if (hosted) {
      const refresh = () => {
        if (!document.hidden) void refreshDirectory().catch(() => {}); // Keep the cached roster while offline.
      };
      input.addEventListener('focus', refresh);
      $('task-people').addEventListener('toggle', () => { if ($('task-people').open) refresh(); });
      document.addEventListener('visibilitychange', refresh);
      setInterval(refresh, 10000);
    }
    $('close-setup').onclick = () => $('setup-dialog').close();
    $('add-agent').onclick = () => openSetup(true);

    const exportButton = $('export-session');
    const exportStatus = $('export-status');
    let dismissExport;
    exportButton.onclick = async () => {
      const id = root?.session.session_id;
      if (!id || exportButton.disabled) return;
      clearTimeout(dismissExport);
      exportButton.disabled = true;
      exportStatus.textContent = 'Preparing trace… You can keep chatting.';
      try {
        const blob = await live.download(`/sessions/${id}/task.bttrace`);
        const link = element('a');
        link.href = URL.createObjectURL(blob);
        link.download = `belltower-${id}.bttrace`;
        link.hidden = true;
        document.body.append(link);
        try {
          link.click();
          exportedChats.add(id);
          if (id === root?.session.session_id) renderHeader();
          exportStatus.replaceChildren('Trace download started', element('code', link.download));
        } finally {
          link.remove();
          setTimeout(() => URL.revokeObjectURL(link.href), 60000);
        }
      } catch (error) {
        exportStatus.textContent = 'Export failed · ' + error.message;
      } finally {
        exportButton.disabled = false;
        if (exportedChats.has(id) && !exportStatus.textContent.startsWith('Export failed')) dismissExport = setTimeout(() => { exportStatus.textContent = ''; }, 12000);
      }
    };
    $('share-task').onclick = async () => {
      const link = new URL('/workspace', location.origin);
      link.searchParams.set('task', activeChat);
      if (hosted) link.searchParams.set('space',hosted.space);
      try {
        await navigator.clipboard.writeText(link.href);
        setStatus('Task link copied');
      } catch {
        setStatus('Copy the task link from the address bar.');
      }
    };
    const requested = new URL(location.href).searchParams.get('task');
    const first = requested || tasks.keys().next().value;
    if (first) await openLiveTask(first);
    // Session streams cover chat activity. Only the sidebar needs discovery
    // when a teammate creates a new root session.
    let refreshing = false;
    syncChatNames = async function discoverChats() {
      if (document.hidden || refreshing) return;
      refreshing = true;
      try {
        const {sessions} = await live.json('/chats');
        const previous = [...tasks.values()];
        const changed = previous.length !== sessions.length || sessions.some((task, index) =>
          previous[index]?.session_id !== task.session_id || previous[index]?.display_name !== task.display_name);
        if (changed) {
          tasks.clear();
          for (const task of sessions) tasks.set(task.session_id, task);
          if (root && !tasks.has(activeChat)) {
            const url = new URL(location.href);
            url.searchParams.delete('task');
            location.replace(url);
            return;
          }
          const current = tasks.get(activeChat);
          if (current && root) { root.name = current.display_name || 'New chat'; root.session.display_name = current.display_name; }
          renderChats(); renderHeader();
        }
      } catch {
        // Retain the last list while offline. The next refresh retries.
      } finally {
        refreshing = false;
      }
    }
    setInterval(syncChatNames, 5000);
    document.addEventListener('visibilitychange', syncChatNames);
  }
  $('app').hidden = false;
  $('loading').hidden = true;
}

$('close').addEventListener('click', () => $('inspector').close());
start().catch(error => { $('loading').textContent = error.message; });
