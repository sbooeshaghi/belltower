import {composerCommands} from './composer.mjs';
import {budgetScopes, budgetValues, limitNotice, promptSize, durationText, formatUsd, imageInput, sessionUsage, taskUsage, titleUsage, workspaceFetch, workspacePath, workspaceStorageScope} from './live.mjs';
import {renderProse, renderStreamingProse} from './prose.mjs';
import {addressesPerson, bindMentions, mentionOptions, mentionParts} from './mentions.mjs';
import {previewSpaces, bindSpaces, chooseAudience} from './preview.mjs';
import {chatSummary, hostChatDirectory, newChatComposer} from './chat-start.mjs';
import './chat-directory.mjs';
import {directMessages, recordedDirectActivity} from './direct-messages.mjs';
import {markUnread, messageNotices} from './notifications.mjs';
import {fileBrowser} from './file-browser.mjs';
import {agentNavigation, eventLabel, workflowLabel} from './agent-graph.mjs';
import {fileView} from './files.mjs';
import {activitySummary, appendChunk, callModel, conversation, isContextMaintenance, kind, reportExcerpt, timestamp, toolLabel, toolOutcome, updateToolRequests} from './thread.mjs';
import {applyQueueWindow, bindChatSearch, materializeOnOpen, mergeChatEvents, queueNeedsRefresh, queueRetryButton, refreshQueueAnchor, sessionChat, snapshotPartial} from './chat-window.mjs';
import {agentActivity, providerWait, recoveryEvent, mentionsAgent, liveClient, messageId, wireTime} from './live.mjs';

import {$, attachmentPreview, button, dropdown, element} from './dom.mjs';
import {workspaceTerminals} from './terminal.mjs';
import {bindSettings} from './settings.mjs';
import {desktopProviders} from './provider-keys.mjs';
import {bindModelPicker} from './model-picker.mjs';
const timestampFormat = new Intl.DateTimeFormat(undefined, {hour:'2-digit', minute:'2-digit', second:'2-digit'});
const pretty = value => JSON.stringify(value, null, 2);
const turnLabels = {
  QueuedFollowUp:'Queued follow-up', RelatedSessionMessage:'Agent handoff',
  ApprovalResume:'Resumed after approval', InputResume:'Resumed after input', SteerFollowUp:'Steered follow-up'
};

// Derive the hue from the recorded identity so every client gets the same color.
function tint(node, identity) {
  let hash = 2166136261;
  for (let i = 0; i < identity.length; i++) hash = Math.imul(hash ^ identity.charCodeAt(i), 16777619);
  // The final mix separates similar IDs, such as adjacent participant numbers.
  hash = Math.imul(hash ^ (hash >>> 16), 0x85ebca6b);
  hash = Math.imul(hash ^ (hash >>> 13), 0xc2b2ae35);
  const hue = ((hash ^ (hash >>> 16)) >>> 0) * 360 / 2 ** 32;
  node.style.setProperty('--speaker', `oklch(44% 0.12 ${hue})`);
  return node;
}

function time(event) {
  const date = timestamp(event.occurred_at);
  const node = element('time', timestampFormat.format(date));
  node.dateTime = date.toISOString();
  node.title = date.toLocaleString();
  return node;
}

function robot() {
  return $('chat-agent').querySelector('svg').cloneNode(true);
}

function messageShell(user, own, name, identity, query, at) {
  const row = user ? 'user' + (own ? ' initiating-speaker' : '') : 'assistant';
  const node = element('article', null, 'message '+row);
  tint(node, (user ? 'person:' : 'agent:') + identity);
  const meta = element('header', null, 'message-meta');
  const label = element('strong');
  highlight(label, name, query);
  if (!user) meta.append(robot());
  meta.append(label);
  if (at) meta.append(time({occurred_at:at}));
  const body = element('div', null, 'bubble');
  node.append(meta, body);
  return {node,meta,body};
}

export function participantAvatar(name, identity) {
  const words = name.trim().split(/\s+/);
  const initials = (words.length > 1 ? [words[0],words.at(-1)] : words).map(part => Array.from(part)[0]).join('').toUpperCase();
  const node = element('span', initials, 'avatar');
  node.setAttribute('aria-hidden', 'true');
  return tint(node, identity);
}

// Render the same request in hosted and account conversations. The caller
// owns authorization and only offers a persistent decision where supported.
export function approvalControls(row,toolName,args,decide,automaticLabel) {
  const actions = element('div', null, 'action-buttons');
  const resolve = async (approved,automatic = false) => {
    const buttons = actions.querySelectorAll('button');
    buttons.forEach(item => { item.disabled = true; });
    try { await decide(approved,automatic); }
    finally { buttons.forEach(item => { item.disabled = false; }); }
  };
  actions.append(button('Approve once', () => resolve(true), 'control'));
  if (automaticLabel) actions.append(button(automaticLabel, () => resolve(true,true), 'control'));
  actions.append(button('Deny', () => resolve(false), 'control'));
  if (args) row.append(button('Tool request', () => inspect('Tool request', toolName, pretty(args)), 'text-button'));
  row.append(actions);
}

export function questionControls(form,{question,choices},respond) {
  const answer = choices?.length ? element('select') : element('input');
  answer.required = true;
  answer.setAttribute('aria-label', question);
  for (const choice of choices || []) answer.append(element('option', choice));
  const submit = element('button', 'Answer', 'control');
  form.append(element('strong', question), answer, submit);
  form.onsubmit = async event => {
    event.preventDefault();
    if (submit.disabled) return;
    submit.disabled = true;
    try { await respond(answer.value); }
    finally { submit.disabled = false; }
  };
}

export function displayAccount(name,icon) {
  $('my-profile').replaceChildren(icon,element('span',name,'profile-name'));
  $('my-profile').setAttribute('aria-description',name);
  $('my-profile').title = name + ' · Your account';
  $('account-menu-name').textContent = $('account-name').textContent = name;
}

export function bindAccountMenu(openSettings,drawUsage) {
  const accountMenu = dropdown($('account-menu'));
  $('my-profile').onclick = () => { drawUsage?.(); accountMenu.open($('my-profile')); };
  for (const item of $('account-menu').querySelectorAll('[data-section]')) item.onclick = () => {
    accountMenu.close(); openSettings(item.dataset.section,$('my-profile'));
  };
}

export function accountMessage({author,name,own,text,agent,at,model}) {
  const {node,meta,body} = messageShell(!agent,own,agent ? 'Agent' : name,author,'',at && wireTime(new Date(at)));
  if (agent) meta.append(element('span','via '+name));
  if (model) meta.append(element('span',model,'reply-model'));
  body.append(messageText(text,'','message-body'));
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
  $('file-download').onclick = null;
  $('file-body').removeAttribute('aria-label');
  $('file-meta').textContent = '';
  $('file-download').hidden = true;
  $('file-preview').hidden = true;
  $('details-body').hidden = false;
}
let inspectorVersion = 0;
function inspect(title, meta, text) {
  $('inspector-title').textContent = title;
  $('inspector-meta').textContent = meta;
  const body = $('inspector-body');
  body.replaceChildren(element('pre',text));
  $('close').onclick = () => $('inspector').close();
  if (!$('inspector').open) $('inspector').showModal();
  body.scrollTop = 0;
  return ++inspectorVersion;
}

function inspectFile(path, read, live, downloadFile, opened) {
  closeFile();
  activePreview = {path,read,live,downloadFile,opened};
  $('file-body').textContent = 'Opening file…';
  $('file-body').scrollTo(0,0);
  $('file-body').setAttribute('aria-label',path);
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
      view.meta = [caption,size.toLocaleString()+(size === 1 ? ' byte' : ' bytes')].filter(Boolean).join(' · ');
      view.opened(view.path);
    }
    $('file-meta').textContent = view.meta || '';
  } catch (error) {
    if (view === activePreview) {
      if (view.meta) $('file-meta').textContent = view.meta+' · Preview could not refresh';
      else $('file-body').textContent = error.message;
    }
  } finally { view.loading = false; }
}

function evidence(event, label = 'Recorded event', exact) {
  const reference = `${kind(event)} · ${event.event_id}`;
  return button(label, async () => {
    if (!Object.hasOwn(event, 'deferred')) {
      inspect(label, reference, pretty(event));
      return;
    }
    const version = inspect(label, reference, 'Loading the original event…');
    try {
      const original = await exact(event);
      if (version === inspectorVersion && $('inspector').open) inspect(label, reference, pretty(original));
    } catch (error) {
      if (version === inspectorVersion && $('inspector').open) inspect(label, reference, error.message);
    }
  }, 'evidence');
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
  renderProse(node, text, inline, (target, value) => highlight(target,value,query), query);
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

function hydrateDisclosure(container, preview, event, label, readExact, draw) {
  const disclosure = element('details', null, 'text-limit');
  const heading = element('summary', label);
  const body = element('div', null, 'long-text');
  disclosure.append(heading, body);
  container.append(preview, disclosure);
  let loading = false, ready = false;
  async function load() {
    if (!disclosure.open || loading || ready) return;
    loading = true;
    body.replaceChildren(element('p', 'Loading the full message…'));
    try {
      const original = await readExact(event);
      body.replaceChildren(draw(original), evidence(original));
      ready = true;
      update();
    } catch (error) {
      body.replaceChildren(element('p', error.message), button('Retry', load, 'text-button'));
    } finally { loading = false; }
  }
  function update() {
    preview.hidden = disclosure.open && ready;
    heading.textContent = preview.hidden ? 'Show less' : label;
  }
  disclosure.addEventListener('toggle', () => { update(); void load(); });
}

function imagePreviews(parent, images, session, live) {
  for (const image of images || []) {
    if (!live) {
      parent.append(element('span','Image attachment'));
      continue;
    }
    const details = element('details',null,'recorded-image');
    details.append(element('summary','View image'));
    details.ontoggle = async () => {
      if (!details.open || details.childElementCount > 1) return;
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

function toolBody(content, item, query, live, exact) {
  const {data, event, result} = item;
  const outcome = toolOutcome(item);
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
      content.append(element('div', 'Output', 'part-label'), plainBlock(typeof output?.content === 'string' ? output.content : pretty(output ?? null), query));
    }
  }
  imagePreviews(content, outcome?.images, event.session_id, live);
  content.append(evidence(event, item.type === 'result' ? 'Result event' : 'Call event', exact));
  if (result) content.append(evidence(result, 'Result event', exact));
  if (item.policyApproval) content.append(evidence(item.policyApproval, 'Policy approval', exact));
}

function tool(item, query, live, exact, searchEvent, prior) {
  const {data, event, result} = item;
  const outcome = toolOutcome(item);
  const details = element('details', null, 'tool');
  details.dataset.step = event.event_id;
  details.open = Boolean(searchEvent || (query && activityMatches(item,query)) || prior?.open);
  const label = element('summary', null, 'tool-heading');
  highlight(label, toolLabel(data), query);
  if (!outcome || outcome.is_error) {
    label.append(element('span', outcome ? 'Failed' : 'No recorded result', `tool-state${outcome ? ' error' : ''}`));
  }
  label.append(time(event));
  details.append(label);
  const content = element('div', null, 'tool-content');
  details.append(content);
  const populate = materializeOnOpen(details, () => {
    if (event.deferred || result?.deferred) deferredTool(content,item,query,live,exact,searchEvent);
    else toolBody(content,item,query,live,exact);
    if (prior) [...content.querySelectorAll('details')].forEach((part, i) => {
      if (prior.nested[i] !== undefined && !(query && part.open)) part.open = prior.nested[i];
    });
  });
  populate();
  return details;
}

function deferredTool(content, item, query, live, exact, searchEvent) {
  const {event, result} = item;
  const matched = searchEvent === event.event_id && !event.deferred ? event :
    searchEvent === result?.event_id && !result?.deferred ? result : null;
  const exactMatch = matched && element('div');
  if (exactMatch) {
    toolBody(exactMatch, {type:matched === result ? 'result' : item.type, event:matched,
      data:matched.payload[kind(matched)]}, query, live, exact);
    content.append(exactMatch);
  }
  const reveal = element('details');
  const status = element('div', null, 'tool-content');
  reveal.append(element('summary', 'Load full tool details'), status);
  content.append(reveal);
  let loading = false, resolved = false;
  async function load() {
    if (!reveal.open || loading || resolved) return;
    loading = true;
    status.textContent = 'Loading tool details…';
    try {
      const [original, output] = await Promise.all([
        event.deferred ? exact(event) : event,
        result?.deferred ? exact(result) : result
      ]);
      status.replaceChildren();
      toolBody(status, {...item, event:original, data:original.payload[kind(original)], result:output}, query, live, exact);
      resolved = true;
      if (exactMatch) exactMatch.hidden = reveal.open;
    } catch (error) {
      status.replaceChildren(element('p', error.message), button('Retry', load, 'text-button'));
    } finally { loading = false; }
  }
  reveal.addEventListener('toggle', () => {
    if (exactMatch) exactMatch.hidden = resolved && reveal.open;
    void load();
  });
}

function activityMatches(item, query) {
  return (item.text || toolLabel(item.data)).toLowerCase().includes(query)
    || pretty(item.data || '').toLowerCase().includes(query)
    || pretty(item.result?.payload || '').toLowerCase().includes(query);
}

function renderActivity(block, query, live, exact, prior, searchEvent) {
  const group = element('details', null, 'activity');
  const {label, failed, missing} = activitySummary(block.items);
  const heading = element('summary', label);
  if (failed) heading.append(element('span', `${failed} failed`, 'tool-state error'));
  if (missing) heading.append(element('span', `${missing} without result`, 'tool-state'));
  heading.append(time(block.event));
  const body = element('div', null, 'activity-body');
  group.append(heading, body);
  const populate = materializeOnOpen(group, () => {
    for (const item of block.items) {
      const matched = searchEvent && [item.event, item.result, item.policyApproval].some(event => event?.event_id === searchEvent);
      const row = tool(item, searchEvent && !matched ? '' : query, live, exact, matched ? searchEvent : undefined,
        prior?.steps?.get(item.event.event_id));
      if (matched) row.classList.add('current-match');
      body.append(row);
    }
  });
  group.open = Boolean(query || searchEvent || prior?.open);
  populate();
  return group;
}

function reasoningKey(event, ordinal, summary) {
  return (summary ? 'summary:' : 'reasoning:') + (ordinal == null ? event.event_id : event.turn_id + '/' + ordinal);
}

function reasoningDetails(event, text, query, recorded, summary, exact) {
  const details = element('details', null, 'activity');
  const heading = element('summary', summary ? 'Reasoning summary' : 'Reasoning');
  heading.append(time(event));
  const body = element('div', null, 'tool-content');
  body.append(plainBlock(text, query));
  if (recorded) body.append(evidence(event, 'Recorded event', exact));
  details.append(heading, body);
  details.open = Boolean(query);
  return details;
}

const validName = name => /^[\p{L}\p{N} ._-]{1,64}$/u.test(name);
const replyDraftPrefix = 'belltower.reply-draft.v1.';
const fileTabsPrefix = 'belltower.file-tabs.v1.';

function clearStoredWorkspaceDrafts() {
  try {
    for (const key of Object.keys(sessionStorage)) {
      if (key.startsWith(replyDraftPrefix) || key.startsWith(fileTabsPrefix)) sessionStorage.removeItem(key);
    }
  } catch {}
}

async function connect(hosted, desktop, subject, onExpired) {
  let connected = false;
  const client = liveClient(null, () => {
    if (hosted || desktop) { clearStoredWorkspaceDrafts(); onExpired(); }
    // A failed initial listing must settle on Retry instead of reloading the same failed request.
    if (connected) { connected = false; location.reload(); }
  }, hosted ? '/w/'+encodeURIComponent(hosted.space) : '', hosted?.account.subject);
  async function enter(name) {
    const chatListPath = '/chats?' + new URLSearchParams({activity_for:name});
    const listChats = async (forceWorkspace = false) => {
      const directory = !forceWorkspace && hosted && !hosted.chat_only && (location.hash.startsWith('#dm/') || location.hash === '#new-chat');
      const listing = await client.json(chatListPath + (directory ? '&view=directory' : ''));
      const empty = new Set(listing.empty);
      for (const session of listing.sessions) {
        if (empty.has(session.session_id)) session.empty = true;
        if (directory) session.directoryOnly = true;
      }
      return listing;
    };
    const listing = await listChats();
    connected = true;
    return {...client, listing, listChats, connections:[], name};
  }
  if (hosted) return enter(hosted.account.subject);
  if (desktop && subject) return enter(subject);
  throw new Error('Sign in with ORCID through OpenSci to open this host.');
}

const recordedTags = new Set([
  'CompletionRequested', 'TurnStarted', 'MessageAppended', 'ToolCallRequested', 'ToolExecutionFinished',
  'ToolApprovalRequested', 'ToolApprovalResolved', 'SessionSpawned',
  'SessionQueuedMessageEnqueued', 'SessionQueuedMessageResolved', 'CompletionFinished', 'RelatedSessionMessageRecorded', 'SessionError', 'ContextCompacted', 'TurnFinished'
]);

function bindTray(id, handle, property, preference, direction, toggle) {
  const compactTrays = matchMedia('(max-width: 600px)'), app = $('app');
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
    if (pane.hidden || !divider.getClientRects().length || !app.clientWidth) return;
    const left = direction === 1, css = getComputedStyle(app);
    const available = app.clientWidth;
    const filesMin = parseFloat(css.getPropertyValue('--files-min'));
    const filesBesideChat = !$('details').hidden && $('file-divider').getClientRects().length > 0;
    const reserved = left ? (filesBesideChat ? (keepOther ? $('details').offsetWidth : filesMin) : 0)
      : ($('sidebar').hidden ? 0 : $('sidebar').offsetWidth);
    const max = Math.max(1, available - reserved - parseFloat(css.getPropertyValue('--workspace-min')));
    const min = Math.min(max, left ? 150 : filesMin);
    const initial = left ? Math.min(246, Math.max(192, app.clientWidth * .18))
      : Math.min(580, Math.max(filesMin, app.clientWidth * .30));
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

export function bindChatTrays({browser, refresh, initiallyOpen = false, unavailable = () => false, guest = false}) {
  const compactTrays = matchMedia('(max-width: 600px)');
  const sidebarBySize = {wide: true, compact: false};
  const sidebarSize = () => compactTrays.matches ? 'compact' : 'wide';
  let sidebarOpen = sidebarBySize[sidebarSize()];
  let detailsOpen = initiallyOpen;
  let browserFocused = false;

  const app = $('app');
  const chatTray = bindTray('sidebar', 'chat-divider', '--chat-width', 'chatWidth', 1, toggleSidebar);
  const fileTray = bindTray('details', 'file-divider', '--detail-width', 'fileWidth', -1, toggleDetails);

  function sizeTrays() {
    if (browserFocused) return;
    chatTray();
    fileTray();
  }
  new ResizeObserver(sizeTrays).observe(app);

  function renderTrays() {
    const rightVisible = !unavailable() && detailsOpen && (browserFocused || !(compactTrays.matches && sidebarOpen));
    $('app').classList.toggle('sidebar-open', sidebarOpen);
    $('app').classList.toggle('details-open', rightVisible);
    $('app').classList.toggle('browser-focused', rightVisible && browserFocused);
    $('sidebar').hidden = !sidebarOpen;
    $('toolbar-new-chat').hidden = sidebarOpen || guest;
    $('details').hidden = !rightVisible;
    const focus = $('focus-browser'), focusLabel = browserFocused ? 'Back to chat' : 'Expand file browser';
    focus.title = focusLabel; focus.setAttribute('aria-label',focusLabel);
    focus.setAttribute('aria-pressed',String(browserFocused));
    focus.querySelector('span').hidden = !browserFocused;
    focus.querySelector('use').setAttribute('href',browserFocused ? '#i-back' : '#i-expand');
    sizeTrays();
    $('show-sidebar').title = sidebarOpen ? 'Close chat list' : 'Open chat list';
    $('show-sidebar').setAttribute('aria-label',$('show-sidebar').title);
    $('show-sidebar').setAttribute('aria-expanded', String(sidebarOpen));
    $('show-details').hidden = Boolean(unavailable());
    $('show-details').title = rightVisible ? 'Close file browser' : 'Open file browser';
    $('show-details').setAttribute('aria-label', $('show-details').title);
    $('show-details').setAttribute('aria-expanded', String(rightVisible));
  }

  function toggleSidebar(open) {
    browserFocused = false;
    sidebarBySize[sidebarSize()] = sidebarOpen = open;
    renderTrays();
    $('show-sidebar').focus();
  }

  function toggleDetails(open) {
    if (unavailable()) return;
    if (!open) browserFocused = false;
    detailsOpen = open;
    if (open && compactTrays.matches) sidebarBySize.compact = sidebarOpen = false;
    if (open && activePreview?.live) void refreshPreview(activePreview);
    else if (open && browser.page()?.kind !== 'graph') refresh();
    renderTrays();
    $('show-details').focus({preventScroll:true});
  }

  $('show-sidebar').onclick = () => toggleSidebar(!sidebarOpen);
  $('show-details').onclick = () => toggleDetails($('details').hidden);
  $('toolbar-new-chat').onclick = () => $('new-chat').click();
  $('focus-browser').onclick = () => {
    browserFocused = !browserFocused;
    renderTrays();
    $('focus-browser').focus({preventScroll:true});
  };
  compactTrays.onchange = () => {
    const focused = document.activeElement;
    sidebarOpen = sidebarBySize[sidebarSize()];
    renderTrays();
    if (app.contains(focused) && !focused.getClientRects().length) {
      ($('details').contains(focused) ? $('show-details') : $('show-sidebar')).focus({preventScroll:true});
    }
  };
  $('app').addEventListener('keydown', event => {
    if (event.key !== 'Escape' || event.defaultPrevented || event.target.closest('.xterm') || document.querySelector(':popover-open')) return;
    if (!$('settings-page').hidden && !sidebarOpen) { $('leave-settings').click(); event.preventDefault(); }
    else if (browserFocused) { $('focus-browser').click(); event.preventDefault(); }
    else if ($('task-people').open) { $('task-people').open = false; $('participants').focus(); }
    else if (activePreview && $('details').contains(event.target)) { browser.up(); event.preventDefault(); }
    else if (compactTrays.matches && sidebarOpen) toggleSidebar(false);
    else if ($('details').contains(event.target)) toggleDetails(false);
  });
  return {compactTrays,renderTrays,toggleDetails,toggleSidebar,
    get sidebarOpen() { return sidebarOpen; },
    get detailsOpen() { return detailsOpen; },
    set detailsOpen(open) { detailsOpen = open; },
    leaveFocus() { browserFocused = false; }};
}

// Account conversations and hosted chats use the same server totals and
// popover. Only name individual calls when their trace events are loaded.
export function bindTaskUsage(views = () => [],name = () => null) {
  $('close-budget').onclick = () => $('budget-dialog').close();
  const usageMenu = dropdown($('usage-details'));
  $('session-usage').onclick = event => usageMenu.open(event.currentTarget);
  $('usage-details').addEventListener('click', event => {
    if (event.target.closest('button')) usageMenu.close();
  }, true);

  // The server owns the counts. Name only calls present in the loaded trace,
  // which can be a window into a larger chat or a subset of the child sessions.
  let usageToolCount;
  function describeTools() {
    const tools = new Map();
    let loaded = 0;
    for (const view of views()) {
      for (const event of view?.events || []) {
        const name = event.payload?.ToolCallRequested?.tool_name;
        if (!name) continue;
        tools.set(name,(tools.get(name) || 0)+1);
        loaded++;
      }
    }
    const total = usageToolCount;
    const names = [...tools].map(([name,n]) => name+' × '+n);
    if (loaded < total) names.push((total-loaded).toLocaleString()+' more');
    $('usage-tool-names').textContent = loaded && loaded <= total ? names.join(' · ') : '';
  }
  $('usage-details').addEventListener('toggle',() => { if (usageMenu.visible()) describeTools(); });

  function draw({id,snapshot,wholeTask = true,editable = false,missing = false,showInAccount = false} = {}) {
    const panel = $('session-usage');
    const accountUsage = $('account-usage');
    accountUsage.hidden = true;
    panel.hidden = !id;
    if (panel.hidden) { usageMenu.close(); return; }
    const scope = wholeTask ? 'Task usage' : 'Subagent usage';
    $('usage-scope').textContent = scope;
    panel.title = scope+' and limits';
    const edit = $('edit-budget');
    const fields = taskUsage(snapshot, id);
    edit.hidden = !editable || !fields;
    edit.textContent = budgetScopes(snapshot, id).length ? 'Limits set' : 'Limits';
    edit.setAttribute('aria-label', wholeTask ? 'Edit task limits' : `Edit limits for ${name(id)}`);
    const notice = $('usage-notice');
    notice.textContent = fields ? (missing ? 'Usage may be out of date' : '')
      : (missing ? 'Usage unavailable' : 'Loading usage…');
    notice.hidden = !notice.textContent;
    $('usage-metrics').hidden = $('usage-totals').hidden = !fields;
    $('usage-subagents').textContent = fields?.subagents ? 'Agent graph · '+fields.subagents : 'Agent graph';
    if (!fields) {
      panel.setAttribute('aria-label',scope+' · '+notice.textContent);
      return;
    }
    if (showInAccount) {
      accountUsage.textContent = (wholeTask ? 'This chat' : 'This subagent') + ' · ' + fields.tokens + ' · ' + fields.price;
      accountUsage.hidden = false;
    }
    panel.setAttribute('aria-label', [scope, fields.tokens, fields.price, notice.textContent].filter(Boolean).join(' · '));
    $('usage-tokens').textContent = fields.tokens;
    $('usage-short').textContent = fields.shortTokens;
    $('usage-price').textContent = '(' + fields.compactPrice + ')';
    panel.title = panel.getAttribute('aria-label');
    $('usage-cost').textContent = fields.tokens+' · '+fields.price;
    const title = $('usage-title');
    title.textContent = wholeTask ? titleUsage(snapshot.title_usage) : '';
    title.hidden = !title.textContent;
    const selectedRow = snapshot.sessions.find(row => row.session_id === id);
    const limit = limitNotice(snapshot,id);
    $('usage-limit').textContent = limit;
    $('usage-limit').hidden = !limit;
    if (limit) {
      notice.textContent = limit;
      notice.hidden = false;
      panel.title = panel.title + ' · ' + limit;
      panel.setAttribute('aria-label',panel.title);
    }
    $('usage-context').textContent = wholeTask && snapshot.sessions.length > 1 ? '' : promptSize(selectedRow);
    $('usage-context').hidden = !$('usage-context').textContent;
    $('usage-time').textContent = fields.time+' across turns';
    $('usage-tools').textContent = fields.tools+' · '+fields.calls;
    usageToolCount = fields.toolCount;
    if (usageMenu.visible()) describeTools();
    $('usage-models').textContent = fields.modelNames;
    const rows = $('usage-sessions');
    rows.replaceChildren();
    if (wholeTask && snapshot.sessions.length > 1) {
      for (const row of snapshot.sessions) {
        if (!row.usage) continue;
        const report = sessionUsage(row.usage);
        const label = row.session_id === id ? 'Main chat' : name(row.session_id) || 'Subagent';
        rows.append(element('strong',label),element('span',report.tools+' · '+report.tokens+' · '+report.price));
        if (promptSize(row)) rows.append(element('span',promptSize(row)));
      }
    }
  }
  return {draw,close:usageMenu.close};
}

function readLimits(prefix, initial) {
  const field = name => $(prefix + 'budget-' + name).value;
  return budgetValues(field('cost'),field('time'),initial,{tokens:field('tokens'),turns:field('turns')});
}
export function budgetEditor(title, description, initial, outer, apply) {
  const form = $('budget-form'), dialog = $('budget-dialog'), saveBudget = $('save-budget');
  $('budget-title').textContent = title;
  $('budget-scope').textContent = description;
  const inherited = $('inherited-limits');
  inherited.replaceChildren(...outer.map(scope => element('li','Inherited · '+scope)));
  inherited.hidden = !outer.length;
  $('budget-cost').value = initial?.max_cost_usd ?? '';
  $('budget-time').value = initial?.max_wall_clock_seconds ?? '';
  $('budget-tokens').value = initial?.max_tokens ?? '';
  $('budget-turns').value = initial?.max_turns ?? '';
  $('budget-error').textContent = '';
  saveBudget.disabled = false;
  form.onsubmit = async function submit(event) {
    event.preventDefault();
    if (saveBudget.disabled) return;
    saveBudget.disabled = true;
    $('budget-error').textContent = '';
    try {
      await apply(readLimits('',initial));
      if (form.onsubmit === submit) dialog.close();
    } catch (error) {
      if (form.onsubmit === submit) $('budget-error').textContent = error.message;
    } finally {
      if (form.onsubmit === submit) saveBudget.disabled = false;
    }
  };
  dialog.showModal();
}

export function bindNotifications(items, openSidebar) {
  function drawNotifications() {
    const rows = items();
    $('notifications').toggleAttribute('data-unread',rows.length > 0);
    if (!rows.length) rows.push(element('p','You’re all caught up.'));
    $('notification-items').replaceChildren(...rows);
  }
  function showNotifications(open) {
    $('sidebar').classList.toggle('showing-notices',open);
    $('notification-list').hidden = !open;
    $('notifications').setAttribute('aria-expanded',String(open));
    if (open) { drawNotifications(); openSidebar(); $('back-chats').focus(); }
  }
  $('notifications').onclick = () => showNotifications($('notification-list').hidden);
  $('back-chats').onclick = () => { showNotifications(false); $('new-chat').focus(); };
  drawNotifications();
  return {drawNotifications,showNotifications};
}

// The view may change during any read. Bind every operation to the original
// task and clear its listing before a different task can become visible.
export function taskFiles({current,browser,base}) {
  let fileVersion = 0;
  let listingKey, listingSession, listingPath, folder = '', fileNotice = '';
  const expandedFolders = new Set();
  function suggestPaths(prefix,entries) {
    $('file-paths').replaceChildren(...Array.from(entries,name => {
      const option = element('option');
      option.value = base()+prefix+name;
      return option;
    }));
  }
  const fileUrl = (id,path) => '/sessions/'+id+'/file?'+new URLSearchParams({path});
  async function downloadPath({live,root}, path, folder) {
    const id = root.session.session_id;
    const data = await live.download(fileUrl(id,path) + '&download=' + (folder ? 'folder' : 'file'));
    saveBlob(data,path.split('/').pop() + (folder ? '.zip' : ''));
  }
  function resetListing() {
    ++fileVersion;
    listingKey = listingPath = listingSession = null;
    $('file-paths').replaceChildren(); $('project-files').replaceChildren();
    $('file-status').textContent = ''; $('file-pages').hidden = true;
  }
  function resetFolder() {
    folder = ''; fileNotice = '';
    expandedFolders.clear();
  }
  async function directory(prefix, after = '') {
    const target = current();
    if (!target) throw new Error('This folder is unavailable.');
    const query = new URLSearchParams({path:prefix.replace(/\/$/,''),after});
    const {entries,more} = await target.live.json('/sessions/'+target.root.session.session_id+'/directory?'+query);
    return {entries,next:more && entries.at(-1)};
  }
  function openFolder(path) {
    const previous = folder;
    folder = path.replace(/\/$/,'');
    if (previous !== folder) fileNotice = '';
    return load(true);
  }
  function preview(path) {
    const target = current();
    if (!target || activePreview?.path === path) return;
    const url = fileUrl(target.root.session.session_id,path);
    inspectFile(path,etag => target.live.file(url,etag),true,() => downloadPath(target,path,false),browser().recordOpened);
  }
  async function load(force = false) {
    const target = current();
    if (!target) return;
    const id = target.root.session.session_id;
    if (!force && listingSession === id) return;
    listingSession = id;
    const version = ++fileVersion;
    const list = $('project-files'), status = $('file-status');
    const page = browser().page();
    const cursors = page.cursors ??= [''];
    const path = folder, after = cursors.at(-1);
    if (listingPath !== path) {
      listingPath = path; listingKey = null;
      $('file-paths').replaceChildren();
      list.replaceChildren();
      $('details-body').scrollTop = 0;
      status.textContent = 'Loading…';
      $('file-pages').hidden = true;
    }
    try {
      const {entries,next} = await directory(path,after);
      if (version !== fileVersion || current()?.root !== target.root) return;
      const key = JSON.stringify([id,path,after,entries]);
      if (listingKey !== key) {
        const prefix = path ? path+'/' : '';
        suggestPaths(prefix,entries);
        browser().listFiles(list,entries,prefix,{
          expanded:expandedFolders,
          download:async (subpath,folder) => {
            try { await downloadPath(target,subpath,folder); }
            catch (error) { if (listingPath === path && current()?.root === target.root) status.textContent = error.message; }
          }
        });
        listingKey = key;
      }
      $('file-pages').hidden = !next && cursors.length === 1;
      $('prev-files').disabled = cursors.length === 1;
      $('next-files').disabled = !next;
      $('prev-files').onclick = () => { cursors.pop(); void load(true); };
      $('next-files').onclick = () => { cursors.push(next); void load(true); };
      status.textContent = fileNotice || (entries.length ? '' : 'Empty folder');
    } catch (e) { if (version === fileVersion) status.textContent = e.message; }
    finally { if (version === fileVersion) listingSession = null; }
  }
  const picker = $('file-input'), upload = $('upload-file');
  let selected;
  upload.onclick = () => { selected = current()?.root; picker.click(); };
  picker.onchange = async () => {
    const file = picker.files[0], target = current();
    picker.value = '';
    if (!target || target.readOnly || selected !== target.root || !file) return;
    const uploadFolder = folder;
    const notify = text => {
      if (current()?.root === target.root && folder === uploadFolder) $('file-status').textContent = fileNotice = text;
    };
    if (file.size > 8 * 1024 * 1024) { notify('Uploads are limited to 8 MiB.'); return; }
    upload.disabled = true; notify('Uploading…');
    try {
      await target.live.upload(fileUrl(target.root.session.session_id,(folder ? folder+'/' : '')+file.name),file);
      if (current()?.root === target.root) await load(true);
      notify('Uploaded '+file.name);
    } catch (error) { notify(error.message); }
    finally { upload.disabled = false; }
  };
  function refresh() {
    if (activePreview?.live) void refreshPreview(activePreview);
    else if (browser().page()?.kind === 'files') void load();
  }
  return {directory,openFolder,preview,close:closeFile,load,resetListing,resetFolder,suggestPaths,refresh};
}

async function start() {
  const response = await workspaceFetch('/api/workspace'+location.search);
  if (!response.ok) throw new Error('Could not open chats on this host.');
  const mode = await response.json();
  const hosted = mode.hosted;
  const textOnly = Boolean(hosted?.text_only);
  const manageKeys = (hosted ? hosted.account.can_manage_provider_keys : mode.desktop)
    ? () => openSettings('keys') : null;
  const guest = Boolean(hosted?.chat_only);
  if (guest && location.hash === '#new-chat') history.replaceState(null, '', location.pathname+location.search);
  let clearedWorkspaceDrafts = false;
  const live = mode.live ? await connect(hosted, mode.desktop, mode.subject, () => { clearedWorkspaceDrafts = true; }) : null;
  const desktopFolders = mode.desktop && mode.host_folders;
  const toolClient = textOnly || (mode.model_only && !desktopFolders) ? null : live;
  const recordedRoster = view => view?.events.findLast(e => e.payload.SessionParticipantsRecorded)?.payload.SessionParticipantsRecorded.participants;
  const rootNames = recordedRoster(mode.sessions?.find(v => mode.root === v.session.session_id)) || {};
  const accountId = hosted?.account.subject || mode.subject;
  const accountName = hosted?.account.name || mode.name;
  function display(id) {
    const own = accountId && (id === accountId || id === hosted?.account.orcid);
    const member = root?.audience?.find(person => person.subject === id)?.name || hosted?.members.find(person => person.subject === id)?.name ||
      (hosted?.host_owner?.subject === id && hosted.host_owner.name);
    if (own && accountName && accountName !== accountId && accountName !== hosted?.account.orcid) return accountName;
    const label = member || selected?.names?.[id] || rootNames[id];
    return own && (!label || label === id) ? 'You' : label || id;
  }
  let readers = null;
  const preview = live ? null : previewSpaces(mode);
  const workspace = preview?.isStudy ? mode : {root:null, sessions:[], checks:[], files:[]};
  const tasks = new Map(live?.listing.sessions
    .map(session => [session.session_id, session]) || []);
  const sessions = new Map(workspace.sessions.map(view => {
    const record = view.session, names = recordedRoster(view);
    const boundary = view.events.findLast(e => e.payload.TurnStarted || e.payload.TurnFinished || e.payload.SessionEnded);
    return [record.session_id, {...view, agentStatus:boundary ? eventLabel(boundary) : 'Idle', name:record.display_name || 'Subagent', names, toolCount:view.events.filter(e => kind(e) === 'ToolCallRequested').length,
      blocks:conversation(view.events,id => names?.[id] || rootNames[id] || id, view.reports)}];
  }));
  let root = sessions.get(workspace.root);
  let firstSpeaker = root?.blocks.find(block => block.role === 'User')?.author;
  let people = [];
  let mentionDirectory, mentionAudience, cachedMentions, refreshMentionMenu;
  let agentsKey;
  const hostedScope = hosted && workspaceStorageScope(hosted.space);
  const storageKey = `belltower.workspace.v1.${live ? (hosted ? hostedScope + '.' + hosted.account.subject : 'live') : preview.current.id}`;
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
  const replies = new Map();
  const desktopReplyDrafts = Boolean(!hosted && mode.desktop && mode.subject);
  const replyScope = hostedScope || (desktopReplyDrafts ? location.origin : null);
  const replyCacheKey = (id,branch) => desktopReplyDrafts && branch ? JSON.stringify([id,branch]) : id;
  function replyFor(id, branch) {
    const cacheKey = replyCacheKey(id,branch);
    if (!replies.has(cacheKey)) replies.set(cacheKey, readReplyDraft(id,branch));
    return replies.get(cacheKey);
  }
  function readReplyDraft(id, branch) {
    const reply = {text:''};
    if (!replyScope || (desktopReplyDrafts && !branch)) return reply;
    // The signed-in Mac view can reopen its branch drafts on the current
    // controller's origin. Storage ends with its WebView or controller port.
    const scope = [replyScope,accountId,id];
    if (desktopReplyDrafts) scope.push(branch);
    const key = reply.storageKey = replyDraftPrefix+JSON.stringify(scope);
    try {
      reply.text = sessionStorage.getItem(key) || '';
      const image = JSON.parse(sessionStorage.getItem(key+'.image'));
      if (typeof image?.name === 'string') reply.missingImage = image;
      const pending = JSON.parse(sessionStorage.getItem(key+'.submission'));
      if (pending?.participant === state.name && pending.id && pending.branch) {
        reply.pendingPost = pending;
        reply.text ||= pending.text;
        reply.missingImage ||= pending.image;
      }
    } catch {}
    return reply;
  }
  function storeReplyDraft(reply) {
    const key = reply.storageKey;
    if (!key || clearedWorkspaceDrafts) return;
    try {
      const {text, attachment, checking, missingImage, pendingPost} = reply;
      const image = missingImage || checking || attachmentDescriptor(attachment);
      if (text?.trim() && text.trim() !== pendingPost?.text) sessionStorage.setItem(key,text);
      else sessionStorage.removeItem(key);
      if (image && (checking || !sameAttachment(image, pendingPost?.image)))
        sessionStorage.setItem(key+'.image',JSON.stringify(image));
      else sessionStorage.removeItem(key+'.image');
      if (pendingPost) {
        // Retain the exact admission request separately from the editable draft.
        // Only its image digest and type survive a reload.
        const {attachment:bytes, ...receipt} = pendingPost;
        sessionStorage.setItem(key+'.submission',JSON.stringify(receipt));
      } else sessionStorage.removeItem(key+'.submission');
    } catch {}
  }
  function attachmentDescriptor(attachment) {
    if (attachment) return {name:attachment.name, hash:attachment.image.hash, type:attachment.image.media_type};
  }
  function sameAttachment(first, second) {
    return first?.hash === second?.hash && first?.type === second?.type;
  }
  if (preview && !root && !state.chats.length) {
    state.chats.push({id:messageId(), title:'New chat', messages:[]});
    save();
  }
  const lastChat = preview && state.chats.find(chat => chat.id === state.lastChat);
  let inbox, directContact, updateDirectory;
  const requestedChat = preview && new URL(location.href).searchParams.get('task');
  let activeChat = (requestedChat && (requestedChat === workspace.root || state.chats.some(chat => chat.id === requestedChat)) && requestedChat) || lastChat?.id || workspace.root || state.chats[0]?.id;
  let selected = activeChat === workspace.root ? root : null;
  const navigation = agentNavigation({
    graph:$('agent-tree'),
    select(id, source) {
      select(id);
      if (source === 'graph' && compactTrays.matches) {
        toggleDetails(false);
        $('session-usage').focus({preventScroll:true});
      }
    },
  });

  const noticePrefix = storageKey + '.notices.' + encodeURIComponent(live?.name || '') + '.';
  const directKey = hosted ? replyDraftPrefix+'dm.'+JSON.stringify([workspacePath,accountId]) : storageKey+'.direct';
  const directNotices = directKey+'.notices.';
  let noticeStorage;
  try { noticeStorage = window.localStorage; } catch {}
  const baseTitle = document.title;
  let currentNotice = null, unreadItems = new Set();
  const notices = live && messageNotices(noticePrefix, noticeStorage, (unread, latest) => {
    for (const row of $('chats').children) markUnread(row.querySelector('.chat-item'), unread.has('chat/'+row.dataset.id));
    for (const row of $('contacts').children) markUnread(row, unread.has('dm/'+row.dataset.peer));
    unreadItems = unread; drawNotifications();
    document.title = unread.size ? '('+unread.size+') '+baseTitle : baseTitle;
    // Changing an unrelated badge must not replay the current announcement.
    if (currentNotice === latest) return;
    currentNotice = latest;
    $('message-notice').hidden = !latest;
    $('message-notice').dataset.source = latest?.source || '';
    const key = latest?.key;
    const label = !key ? '' : key.startsWith('dm/') ? 'Direct message from '+memberLabel(key.slice(3))
      : 'New message in '+chatTitle(key.slice(5));
    $('notice-open').textContent = label;
    $('notice-announcement').textContent = label;
  }, directNotices);
  function visiblePosition() {
    if (!notices || document.hidden || !document.hasFocus() || location.hash === '#new-chat' || location.hash.startsWith('#settings') || !$('settings-page').hidden) return null;
    if (location.hash.startsWith('#dm/') || directContact) return inbox?.position();
    if (root && selected === root) return {key:'chat/'+activeChat, through:root.cursor};
    return null;
  }
  function markVisible() {
    const view = visiblePosition();
    if (view) notices.read(view.key, view.through);
  }
  function openNotice(key) {
    if (!key) return;
    showNotifications(false);
    if (key.startsWith('dm/')) enterDirect(key.slice(3));
    else void openLiveTask(key.slice(5),'push');
  }
  $('notice-open').onclick = () => openNotice(currentNotice?.key);
  const {drawNotifications,showNotifications} = bindNotifications(() => {
    const rows = [...unreadItems].map(key => button(key.startsWith('dm/') ? 'Message from '+memberLabel(key.slice(3)) :
      'New message in '+chatTitle(key.slice(5)),() => openNotice(key),'sidebar-item'));
    const pending = window.workspaceInvitation;
    if (pending) rows.unshift(button('Host invitation',pending.review,'sidebar-item'));
    return rows;
  },() => toggleSidebar(true));
  $('notice-dismiss').onclick = () => notices?.dismiss();
  if (notices) {
    window.addEventListener('focus', markVisible);
    document.addEventListener('visibilitychange', markVisible);
    window.addEventListener('storage', event => {
      if (event.key?.startsWith(noticePrefix) || event.key?.startsWith(directNotices)) notices.refresh();
    });
  }

  let syncChatNames = () => {};
  let fileTimer;
  let lastDirectoryRoot;
  const terminals = workspaceTerminals(() => ({live,root,participant:state.name}));
  let browsingContext = 'chat', folderRequest = 0, returnBrowser;
  async function showWorkspaceFolders(side, path, after = '') {
    const request = ++folderRequest;
    if (!after) side.replaceChildren();
    const status = element('p','Loading…');
    status.setAttribute('role','status');
    side.insertBefore(status,side.querySelector('.control'));
    try {
      const {entries,next} = await browserDirectory(path,after);
      if (request !== folderRequest || !status.isConnected) return;
      for (const name of entries) status.before(browser.link((path ? path+'/' : '')+name,name.slice(0,-1)));
      if (!after && !entries.length && !next) status.before(element('p','No subfolders'));
      if (next) status.before(button('More folders',event => {
        event.currentTarget.remove(); void showWorkspaceFolders(side,path,next);
      },'text-button'));
      status.remove();
      if (browsingContext === 'draft' && !after) side.append(button('Use this folder',() => draft.useFolder(path),'control'));
    } catch (error) { if (request === folderRequest) status.textContent = error.message; }
  }
  // A live workspace can contain both isolated and older fileless chats.
  const peopleOnly = () => Boolean(tasks.get(activeChat)?.people_only);
  const guestAgent = id => Boolean(tasks.get(id)?.guest_agent);
  const canMentionAgent = () => !peopleOnly() && (!textOnly || guestAgent(activeChat));
  const projectRoot = () => root?.session.project_root || tasks.get(activeChat)?.project_root;
  const chatOnly = () => projectRoot() === '/no-files' || (mode.model_only && (!desktopFolders || !projectRoot()));
  const hasChatFiles = () => !chatOnly() && (!textOnly || Boolean(tasks.get(activeChat)?.guest_files));
  const canListProjects = () => !textOnly && (mode.desktop ? mode.sandbox : hosted?.project_folders);
  const hasFiles = () => !live || (browsingContext === 'chat' ? hasChatFiles() : canListProjects());
  // Restricted listings omit the host path. Scope their tabs to the chat even
  // when a later workflow snapshot includes a directory name.
  const fileScope = session => textOnly ? session.session_id : session.project_root;
  function browserBase() {
    if (!live || textOnly) return '/';
    const directory = (browsingContext === 'chat' && root?.session.project_root) || mode.project_root || '/';
    return directory.replaceAll('\\','/').replace(/\/+$/,'')+'/';
  }
  async function browserDirectory(prefix, after = '') {
    if (!live) return {entries:recordedEntries(prefix)};
    const path = prefix.replace(/\/$/,'');
    if (browsingContext !== 'chat' && canListProjects()) {
      const query = new URLSearchParams({path,after});
      const result = await live.json('/projects?'+query);
      return {entries:result.folders.map(name => name+'/'),next:result.after};
    }
    if (browsingContext !== 'chat' || !hasChatFiles() || !root?.workspaceReady)
      throw new Error('This folder is unavailable.');
    return files.directory(prefix,after);
  }
  const files = taskFiles({
    current:() => live && browsingContext === 'chat' && hasChatFiles() && root?.workspaceReady ?
      {live,root,readOnly:textOnly} : null,
    browser:() => browser,base:browserBase
  });
  function browserHome() {
    if (live) $('workspace-scope').hidden = !hasFiles();
    const available = hasFiles();
    $('file-location').hidden = $('browser-home').querySelector('[data-page=files]').hidden = !available;
    const hint = $('browser-empty');
    hint.hidden = available;
    if (!available) hint.textContent = guest ? 'This chat has no shared folder.' : browsingContext === 'chat' && chatOnly()
      ? 'This chat has no files. Choose a folder when starting a new chat to use tools.'
      : textOnly ? 'Files are unavailable for this chat.' : 'Start a chat in your chosen folder to browse its files.';
  }
  const browser = fileBrowser(page => {
    terminals.hide();
    const side = $('browser-panel');
    ++folderRequest;
    browserHome();
    const available = hasFiles();
    const isFolder = available && page.kind === 'files' && (!page.path || page.path.endsWith('/'));
    $('upload-file').hidden = !live || !isFolder || textOnly || browsingContext !== 'chat';
    const projects = live && browsingContext !== 'chat';
    if (projects) {
      closeFile(); $('details-body').hidden = $('graph-panel').hidden = true;
      side.replaceChildren(); side.hidden = page.kind === 'home';
      if (page.kind === 'files' && available) void showWorkspaceFolders(side,page.path.replace(/^\/+|\/+$/g,''));
      else if (!side.hidden) side.append(element('p','Open a chat to use this tool.'));
      return;
    }
    if (page.kind !== 'files' || isFolder) closeFile();
    $('graph-panel').hidden = page.kind !== 'graph' || !selected || Boolean(directContact);
    side.hidden = ['home','files','graph'].includes(page.kind);
    side.replaceChildren();
    $('details-body').hidden = !isFolder;
    if (page.kind === 'files' && available) {
      const path = page.path;
      if (isFolder) {
        if (live) void files.openFolder(path);
        else showRecordedFolder(path);
      } else if (live) files.preview(path);
      else if (activePreview?.path !== path) {
        inspectFile(path,() => {
          const file = workspace.files.find(file => file.name === path);
          if (!file) throw new Error('File not found in this project.');
          const blob = new Blob([file.text]);
          return {blob,size:blob.size};
        },false,null,browser.recordOpened);
      }
    } else if (page.kind === 'graph') {
      if (live && root?.workspaceReady && !directContact) void refreshWorkflow(root);
    } else if (page.kind === 'matches' && available) {
      side.append(element('h3','Matching files'),...page.paths.map(path => browser.link(path.slice(browserBase().length),path)));
    } else if (page.kind === 'terminal') {
      if (live && !textOnly && hasChatFiles() && root && !directContact) terminals.show(page,side);
    }
  }, {dispose:page => terminals.close(page),allowWorkspaceTools:hasFiles,base:browserBase,directory:browserDirectory});

  function recordedEntries(prefix) {
    return [...new Set(workspace.files.filter(f => f.name.startsWith(prefix))
      .map(f => f.name.slice(prefix.length).match(/^[^/]+\/?/u)?.[0]).filter(Boolean))];
  }
  function showRecordedFolder(prefix = '') {
    const entries = recordedEntries(prefix);
    files.suggestPaths(prefix,entries);
    browser.listFiles($('files'),entries,prefix);
    if (!entries.length) $('files').textContent = 'No recorded files here.';
  }
  function fileTabsKey(task) {
    if (!hosted || clearedWorkspaceDrafts || !task || !hasChatFiles()) return null;
    const id = task.session.session_id;
    return fileTabsPrefix+JSON.stringify([hostedScope,accountId,id]);
  }
  function saveFileTabs() {
    const key = fileTabsKey(root);
    const detached = browsingContext !== 'chat' && returnBrowser?.task === activeChat && returnBrowser.state;
    if (!key || (browsingContext !== 'chat' && !detached)) return;
    try {
      const saved = browser.snapshot(detached || undefined);
      sessionStorage.setItem(key,JSON.stringify({...saved,open:detached ? chatDetailsOpen : trays.detailsOpen}));
    } catch {}
  }
  function restoreFileTabs(task) {
    const key = fileTabsKey(task);
    if (!key || browsingContext !== 'chat') return false;
    try {
      const saved = JSON.parse(sessionStorage.getItem(key));
      if (!browser.restoreSnapshot(saved)) return false;
      trays.detailsOpen = saved.open === true;
      return true;
    } catch {
      return false;
    }
  }
  if (hosted) window.addEventListener('pagehide',saveFileTabs);
  function resetBrowserFolder(task) {
    const graph = browser.page()?.kind === 'graph';
    files.resetFolder();
    if (task && restoreFileTabs(task)) return;
    browser.reset();
    if (graph) browser.openGraph();
  }
  async function loadFiles(force = false) {
    if (browsingContext !== 'chat' || !hasChatFiles() || !live || !root?.workspaceReady) return;
    const directory = fileScope(root.session) || mode.project_root;
    if (!directory) return;
    if (lastDirectoryRoot !== undefined && lastDirectoryRoot !== directory) {
      files.resetListing();
      resetBrowserFolder();
    }
    lastDirectoryRoot = directory;
    return files.load(force);
  }
  const chatMenu = dropdown($('chat-menu'));
  let menuId;
  const localDesign = !live || Boolean(mode.design_preview);
  function chatTitle(id) {
    if (live && tasks.has(id)) return tasks.get(id).display_name || 'New chat';
    return state.chatLabels?.[id] || state.chats.find(chat => chat.id === id)?.title || sessions.get(id)?.name || 'Chat';
  }
  function endRename() {
    $('rename-form').hidden = true;
    $('chat-menu').querySelector('.scope-options').hidden = false;
  }
  async function showChatMenu(id, anchor) {
    if (!id) return;
    menuId = id; endRename();
    $('chat-menu').setAttribute('aria-label','Actions for '+chatTitle(id));
    $('chat-menu-status').textContent = '';
    $('delete-chat').hidden = true;
    $('rename-chat').hidden = textOnly;
    $('export-session').hidden = textOnly || (!live && !(workspace.hasArchive && id === workspace.root));
    $('copy-chat-link').hidden = !live || mode.desktop || mode.host_folders || (hosted?.device && !hosted.spaces.find(s => s.id === hosted.space)?.sharing);
    if (!chatMenu.open(anchor)) return;
    if (hosted) {
      try {
        const access = await live.json('/sessions/'+id+'/audience');
        if (menuId === id) $('delete-chat').hidden = !access.can_delete;
      } catch (error) { if (menuId === id) $('chat-menu-status').textContent = error.message; }
    }
  }
  $('title').onclick = event => showChatMenu(activeChat,event.currentTarget);
  $('rename-chat').onclick = () => {
    $('rename-form').hidden = false; $('chat-menu').querySelector('.scope-options').hidden = true;
    const field = $('chat-name'); field.value = chatTitle(menuId); field.select(); field.focus();
  };
  $('cancel-rename').onclick = endRename;
  $('rename-form').onsubmit = async e => {
    e.preventDefault();
    const id = menuId, name = $('chat-name').value.trim();
    if (textOnly || !name) return;
    try {
      if (!live) { (state.chatLabels ||= {})[id] = name; save(); }
      else {
        const view = sessions.get(id);
        const branch = view?.branch || (await live.json('/sessions/'+id+'/workflow')).inspection.nodes.find(node => node.session.session_id === id)?.active_branch_id;
        if (!branch) throw new Error('This chat is no longer available.');
        await live.json('/sessions/'+id+'/name',{branch_id:branch,display_name:name});
        const task = tasks.get(id);
        if (task) task.display_name = name;
        if (view) { view.session.display_name = name; view.name = name; }
      }
      chatMenu.close(); renderHeader(); renderChats();
    } catch (error) { $('chat-menu-status').textContent = error.message; }
  };
  let switchingTask = 0;
  const streams = new Map();
  let childStream;
  let connectionStatus = '';
  let actionStatus = '';
  let needsRender = false;
  let jumpTurn, matchRecord;

  const thread = $('thread');
  const input = $('message-input');
  const checks = workspace.checks;
  const dates = new Intl.DateTimeFormat(undefined, {month:'short', day:'numeric', year:'numeric'});

  let workspaceActions;
  if (hosted) {
    const current = hosted.spaces.find(space => space.id === hosted.space);
    const accountClient = liveClient(null, () => location.reload(), '', hosted?.account.subject);
    const owner = !current.host_folders && current.owner === hosted.account.subject;
    workspaceActions = bindSpaces(current, () => hosted.spaces, name => accountClient.json('/api/spaces', {name}), {
      invite:owner && !hosted.device && !localDesign && (id => accountClient.json('/api/spaces/'+current.id+'/chats/'+id+'/invite', {})),
      deviceShare:owner && hosted.device && ((action, body) =>
        accountClient.json('/device/spaces/'+current.id+'/'+action, body)),
      rename:owner && !current.native && (name => accountClient.json('/api/spaces/'+current.id+'/name', {name})),
      remove:owner && !current.native && !localDesign && (() => accountClient.json('/api/spaces/'+current.id+'/delete', {})),
    });
    $('delete-chat').onclick = async () => {
      const id = menuId;
      if (!id || !confirm('Delete “'+chatTitle(id)+'” and its subagent chats for everyone? Shared files stay on the host.')) return;
      try {
        await accountClient.json('/api/spaces/'+current.id+'/chats/'+id+'/delete', {});
        chatMenu.close();
        if (id === activeChat) location.assign(workspacePath+'?space='+encodeURIComponent(current.id));
        else { tasks.delete(id); renderChats(); }
      } catch (error) { $('chat-menu-status').textContent = error.message; }
    };
    for (const item of $('space-form').querySelectorAll('[for=space-members], #space-members, small')) item.hidden = true;
    $('audience-title').textContent = 'Chat members';
    $('audience-form').querySelector('p').hidden = true;
  }

  function chatMembers() {
    return root?.audience ?? hosted.members.filter(({subject}) => readers === null || subject === state.name || readers.includes(subject));
  }

  let directoryRequest;
  function refreshDirectory() {
    if (!directoryRequest) {
      directoryRequest = liveClient(null, () => location.reload(), '', hosted.account.subject).json('/api/workspace?space='+encodeURIComponent(hosted.space))
        .then(({hosted:latest}) => {
          if (JSON.stringify(hosted.members) === JSON.stringify(latest.members)) return;
          hosted.members = latest.members;
          refreshProfile();
          inbox?.directory();
          renderPeople();
          renderThread();
          refreshMentionMenu?.();
        }).finally(() => { directoryRequest = null; });
    }
    return directoryRequest;
  }

  function draftConnection(selectedId) {
    if (selectedId) return live.connections?.find(c => c.id === selectedId);
    if (personal) return personal.connection;
    const id = hosted?.connection_id || root?.session.connection_id;
    return live.connections?.find(connection => connection.id === id) || live.connections?.[0];
  }
  let modelKeyRevision = 0;
  function refreshReasoning() {
    if (!modelKeyRevision || !hosted?.reasoning_levels || !$('settings-page').hidden) return;
    if (location.hash === '#new-chat') draft?.update();
    else if (!directContact) drawModel();
  }
  // Model routes advertise reasoning independently. Leave older hosts at their provider default.
  function reasoningOptions(label, connection, model, endpoint, effort, choose, disabled) {
    if (!live || !connection || !model) { label.hidden = true; return; }
    label.hidden = false;
    const select = label.querySelector('select');
    const key = JSON.stringify([connection,model,endpoint || null,modelKeyRevision]);
    function paint() {
      const levels = label.reasoningLevels || [];
      const choices = [...new Set(['', ...levels, ...(effort ? [effort] : [])])];
      const signature = JSON.stringify(choices);
      if (select.dataset.options !== signature) {
        select.replaceChildren(...choices.map(value => new Option(value ? value[0].toUpperCase()+value.slice(1) : 'Auto',value)));
        select.dataset.options = signature;
      }
      select.value = effort || '';
      select.disabled = disabled || !levels.length;
      label.title = select.disabled ? (effort ? 'Reasoning · '+effort : 'Automatic reasoning for this model') : 'Reasoning level';
    }
    label.paintEffort = paint;
    if (label.dataset.route !== key) {
      label.dataset.route = key; label.reasoningLevels = [];
      if (hosted?.reasoning_levels && connection && model) {
        live.endpoints(connection,model).then(routes => {
          if (label.dataset.route !== key) return;
          const candidates = endpoint ? routes.filter(route => route.tag === endpoint) : routes;
          if (candidates.some(route => route.supported_parameters?.some(p => ['reasoning','reasoning_effort'].includes(p))))
            label.reasoningLevels = ['low','medium','high'];
          label.paintEffort();
        }).catch(() => {});
      }
    }
    paint();
    select.onchange = async () => {
      const next = select.value || null; select.disabled = true;
      try { await choose(next); } catch (error) { setStatus(error.message); }
      finally { if (label.dataset.route === key) label.paintEffort(); }
    };
  }
  async function setEffort(view, effort) {
    if (view.appliedEffort === effort) return;
    const url = '/sessions/'+view.session.session_id+'/reasoning';
    let session;
    try { ({session} = await live.json(url,{branch_id:view.branch,settings_revision_id:view.session.settings_revision_id,effort})); }
    catch (error) {
      // The host may have committed our setting just before the connection dropped.
      const current = await live.json(url).catch(() => null);
      if (!current || current.effort !== effort || current.revision !== view.session.settings_revision_id+1) throw error;
      session = {...view.session,settings_revision_id:current.revision};
    }
    view.session = session; view.appliedEffort = effort;
    view.reasoning = {revision:session.settings_revision_id,effort,pinned:false};
    if (!session.parent_session_id) tasks.set(session.session_id,session);
    if (selected === view) drawModel();
  }
  const personal = mode.desktop ? desktopProviders(mode, live, loadConnections, () => {
    draft.update();
    $('reply-enable-search').hidden = !personal.searchLocked;
  }) : null;
  const draft = guest ? null : (hosted || personal) && newChatComposer({
    personal,
    hosted, hostFolders:desktopFolders, modelOnly:mode.model_only, sandbox:mode.sandbox, projectBase:mode.project_root, workspaceActions, storageKey, name:memberLabel, refresh:refreshDirectory, enterToSend:() => state.enterToSend,
    connection:draftConnection, reasoningOptions, setEffort,
    editLimits:(budget,save) => budgetEditor('Task limits','Time and spend include this chat and its subagents.',budget,[],save),
    listProjects:(path,after) => live.json('/projects?'+new URLSearchParams({path,after:after || ''})),
    async pickModel(target) {
      const connections = await loadConnections();
      if (!target.active()) return;
      if (!connections.length) throw new Error('Set up a model connection in Settings to choose a model.');
      return chooseDraftModel({...target,session:{connection_id:draftConnection()?.id,...target.session}});
    },
    async configure(view, settings) {
      // Apply the same route and retention selection as the in-chat picker before dispatch.
      if (view.draftModelApplied) return;
      const {session} = await live.json('/sessions/'+view.session.session_id,{...settings,branch_id:view.branch});
      session.empty = tasks.get(session.session_id)?.empty;
      view.session = session; view.draftModelApplied = true; tasks.set(session.session_id,session);
    },
    async create(display_name, audience, request_id, project, model, budget, native, peopleOnly) {
      const destination = personal
        ? {project_root:native ? project : mode.model_only || project == null ? '' : mode.sandbox ? mode.project_root+(project ? '/'+project : '') : project, connection_id:model?.connection_id || draftConnection().id, approval_mode:'prompt'}
        : {audience, ...(peopleOnly ? {people_only:true} : {}), ...(project != null ? {project} : {})};
      const {session, branch} = await live.json(native && desktopFolders ? '/native/sessions' : '/sessions', {request_id, display_name, ...destination,
        ...(Object.keys(budget).length ? {budget} : {}), ...(model ? {model_id:model.model_id} : {}),
        ...(hosted && model?.connection_id ? {connection_id:model.connection_id} : {})});
      session.empty = true;
      notices.created(session.session_id);
      tasks.set(session.session_id, session);
      renderChats();
      return chatView(session, branch.branch_id);
    },
    resume:(id,branch) => tasks.has(id) ? chatView(tasks.get(id),branch) : null,
    post:postLiveMessage,
    async opened(id, unsent) {
      if (unsent) {
        Object.assign(replies.get(id),unsent);
        storeReplyDraft(replies.get(id));
      }
      await openLiveTask(id,'replace');
      input.focus();
    },
  });
  if (preview) {
    try {
      for (const [id, text] of JSON.parse(sessionStorage.getItem(storageKey + '.drafts') || '[]')) drafts.set(id, text);
      input.value = drafts.get(activeChat) || '';
    } catch {}
    workspaceActions = preview.bind();
    window.addEventListener('pagehide', () => {
      drafts.set(activeChat, input.value);
      try { sessionStorage.setItem(storageKey + '.drafts', JSON.stringify([...drafts])); } catch {}
    });

  }

  function setDate() {
    if (!root?.session.created_at) return;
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
    const reply = selected?.reply;
    const pending = replyScope && reply?.pendingPost;
    const delivery = !pending || reply.sending ? '' : pending.branch !== selected.branch
      ? 'Delivery unconfirmed on another branch.'
      : pending.image && !sameAttachment(pending.image, attachmentDescriptor(reply.attachment))
        ? 'Delivery unconfirmed. Reattach the original image to retry.'
        : reply.text.trim() !== pending.text
          ? 'Delivery unconfirmed. Restore the original text to retry.'
          : 'Delivery unconfirmed. Retry message.';
    $('compose-status').textContent = [connectionStatus === 'Live' ? '' : connectionStatus, actionStatus, delivery].filter(Boolean).join(' · ');
    $('workspace-status').hidden = Boolean(selected) || !actionStatus;
    $('workspace-status').textContent = actionStatus;
  }

  $('stop-turn').onclick = async () => {
    const view = selected, turn = view?.activeTurn;
    if (textOnly || !turn || view.stopping === turn) return;
    view.stopping = turn;
    drawActivity();
    try {
      await live.json('/sessions/' + view.session.session_id + '/cancel', {branch_id:view.branch, turn_id:turn, reason:'Stopped by operator'});
    } catch (error) {
      view.stopping = null;
      if (selected === view) { setStatus(error.message); drawActivity(); }
    }
  };
  let retryTimer;
  function drawActivity() {
    clearTimeout(retryTimer);
    const stop = $('stop-turn');
    stop.hidden = !(live && !textOnly && selected?.activeTurn && selected.streamStatus === 'Live');
    stop.disabled = Boolean(selected?.activeTurn && selected.stopping === selected.activeTurn);
    let status = selected?.streamStatus === 'Live' && selected.activity;
    if (selected?.streamStatus === 'Live' && selected.retryAt != null) {
      status = providerWait(selected.retryAt, Date.now(), selected.retryReason);
      if (selected.retryAt > Date.now()) retryTimer = setTimeout(drawActivity, 1000);
    }
    const label = $('agent-activity');
    label.hidden = !status;
    if (label.textContent !== (status || '')) label.textContent = status || '';
  }

  const usageMenu = bindTaskUsage(() => selected === root ? sessions.values() : [selected],
    id => sessions.get(id)?.name);
  function drawUsage() {
    usageMenu.draw({
      id:selected && !peopleOnly() ? selected.session.session_id : null,
      snapshot:live ? root?.usage : workspace.task_usage,
      wholeTask:selected === root,editable:live && !textOnly,
      missing:root?.usageMissing || (!live && !workspace.task_usage),
      showInAccount:!directContact && browsingContext === 'chat'
    });
  }
  function refreshUsage(task = root, delay = 0) {
    if (!live || !task?.workspaceReady || task !== root || task.usageTimer != null) return;
    if (task.usagePending) { task.usageDirty = true; return; }
    task.usageTimer = setTimeout(async () => {
      task.usageTimer = null;
      if (task !== root) return;
      task.usagePending = true;
      try {
        const usage = await live.json(`/sessions/${task.session.session_id}/task-usage`);
        if (task !== root) return;
        task.usage = usage;
        task.usageMissing = false;
        if (usage.sessions.some(row => !sessions.has(row.session_id))) void refreshWorkflow(task);
      } catch {
        task.usageMissing = true;
      } finally {
        task.usagePending = false;
        if (task === root) drawUsage();
        if (task.usageDirty) {
          task.usageDirty = false;
          refreshUsage(task, 250);
        }
      }
    },delay);
  }

  function scopeLimit(row) {
    const name = row.session_id === root.session.session_id ? 'Task' : (sessions.get(row.session_id)?.name || 'Parent subagent');
    const {max_cost_usd, max_wall_clock_seconds} = row.budget;
    const limits = [];
    if (max_cost_usd != null) {
      const amount = String(max_cost_usd);
      limits.push(amount.includes('e') ? '$' + amount : formatUsd(amount));
    }
    if (max_wall_clock_seconds != null) limits.push(durationText(max_wall_clock_seconds));
    return `${name} · ${limits.join(' / ')}`;
  }
  $('edit-budget').onclick = () => {
    if (textOnly) return;
    const task = root, view = selected;
    const id = view.session.session_id;
    const row = task.usage.sessions.find(row => row.session_id === id);
    if (!row) return;
    const outer = budgetScopes(task.usage, id).filter(scope => scope !== row).map(scopeLimit);
    budgetEditor(view === task ? 'Task limits' : 'Limits for '+view.name,
      view === task ? 'Time and spend include this chat and its subagents.' : 'Time and spend include this subagent and its descendants.',
      row.budget,outer,async budget => {
        if (task !== root || view !== selected) throw new Error('Reopen Limits in the chat you want to edit.');
        await live.json('/sessions/'+id+'/budget', {branch_id:view.branch,budget});
        refreshUsage(task);
      });
  };
  function drawModel() {
    const session = selected?.session;
    const button = $('change-model');
    button.hidden = !session || peopleOnly() || ((!live || textOnly) && !session.model_id);
    button.disabled = Boolean(textOnly);
    $('chat-reasoning').hidden = !session || !live || textOnly || peopleOnly();
    if (button.hidden) return;
    const fallback = live?.connections.find(c => c.id === session.connection_id)?.default_model;
    const id = session.model_id || fallback || 'Model';
    if (live && !textOnly) {
      const view = selected, revision = session.settings_revision_id;
      if (hosted?.reasoning_levels && view.requestedReasoning !== revision) {
        view.requestedReasoning = revision;
        live.json('/sessions/'+session.session_id+'/reasoning').then(value => {
          if (view.session.settings_revision_id === revision) {
            view.reasoning = value; delete view.appliedEffort;
            if (selected === view) drawModel();
          }
        }).catch(() => {});
      }
      const setting = view.reasoning?.revision === revision ? view.reasoning : null;
      reasoningOptions($('chat-reasoning'),session.connection_id,session.model_id || fallback,session.provider_endpoint,
        setting?.effort, value => setEffort(view,value), !setting || setting.pinned);
    }
    const label = [session.connection_id,id, session.provider_endpoint].filter(Boolean).join(' · ');
    button.textContent = id.split('/').pop();
    const action = textOnly ? 'Model' : live ? 'Change model' : 'Browse recorded models';
    button.title = action + ' · ' + label;
    button.setAttribute('aria-label', action + ': ' + label);
  }

  function chatView(session, branch, toolCount) {
    const id = session.session_id;
    return {session, branch, toolCount, reply:replyFor(id,branch), name:session.display_name || (session.session_id !== activeChat ? 'Subagent ' + (sessions.size || 1) : 'Agent'),
      chat:sessionChat(live, session.session_id), blocks:[], events:[], eventIds:new Set(), approvals:new Map(), tools:new Map()};
  }

  function setViewBranch(view, branch) {
    if (view.branch === branch) return;
    view.branch = branch;
    if (!desktopReplyDrafts) return;
    view.reply = replyFor(view.session.session_id,branch);
    if (selected === view) {
      input.value = view.reply.text;
      setStatus(view.reply.error || '');
      updateComposer();
    }
  }
  function mergeWorkflow(nodes) {
    for (const node of nodes) {
      const {session, active_branch_id:branch, tool_call_count:toolCount} = node;
      const previous = sessions.get(session.session_id);
      if (previous) {
        setViewBranch(previous, branch); previous.toolCount = toolCount;
        if (session.settings_revision_id >= (previous.session.settings_revision_id ?? 0)) previous.session = session;
        if (session.display_name) previous.name = session.display_name;
      } else {
        sessions.set(session.session_id, chatView(session, branch, toolCount));
      }
      const view = sessions.get(session.session_id);
      if ((node.last_seq_id ?? 0) >= (view.agentStatusSeq ?? 0)) {
        view.agentStatus = workflowLabel(node);
        view.agentStatusSeq = node.last_seq_id;
      }
    }
  }

  let locations;
  function taskRoute(id, historyMode) {
    const url = new URL(location.href);
    url.searchParams.set('task',id);
    if (hosted) url.searchParams.set('space',hosted.space);
    const leavingOverlay = historyMode && url.hash;
    if (leavingOverlay) url.hash = '';
    if (url.href === location.href) return;
    if (historyMode === 'push') history.pushState(null,'',url);
    else history.replaceState(historyMode ? null : history.state,'',url);
    if (leavingOverlay) pageRoute(false);
  }
  async function openLiveTask(id, historyMode) {
    const version = ++switchingTask;
    let source = location.href;
    locations?.abort();
    if (root?.session.session_id === id) {
      taskRoute(id, historyMode);
      if (selected !== root) select(id);
      if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
      return;
    }
    const controller = new AbortController();
    locations = controller;
    const {signal} = controller;
    try {
      if (tasks.get(id)?.directoryOnly) {
        const listing = await live.listChats(true);
        if (version !== switchingTask || source !== location.href) return;
        for (const chat of listing.sessions) tasks.set(chat.session_id,chat);
        if (tasks.get(id)?.directoryOnly) return unavailableConversation();
        void loadConnections().catch(error => setStatus(error.message));
      }
      const record = tasks.get(id);
      const taskLocation = record || sessions.has(id) ? null : await live.json('/sessions/'+encodeURIComponent(id)+'/location', undefined, signal);
      if (version !== switchingTask || source !== location.href) return;
      const taskId = taskLocation?.root_session_id ?? (sessions.has(id) ? activeChat : id);
      if (taskId === root?.session.session_id) {
        if (sessions.has(id)) select(id);
        else {
          sessions.set(id, chatView({session_id:id}, taskLocation.active_branch_id));
          renderSessionButtons();
          select(id);
          void refreshWorkflow(root);
        }
        return;
      }
      saveFileTabs();
      taskRoute(taskId, historyMode);
      source = location.href;
      root?.audienceWatch?.abort();
      readers = hosted ? [] : null;
      childStream?.abort();
      for (const stream of streams.values()) stream.controller.abort();
      streams.clear();
      if (selected) selected.reply.text = input.value;
      childRequests = [];
      sessions.clear();
      sessionPositions.clear();
      activeChat = taskId;
      root = chatView(tasks.get(taskId) || {session_id:taskId}, id === taskId ? taskLocation?.active_branch_id : undefined);
      sessions.set(taskId, root);
      if (id !== taskId) sessions.set(id, chatView({session_id:id}, taskLocation.active_branch_id));
      selected = sessions.get(id);
      terminals.reset();
      trays.leaveFocus();
      files.resetListing();
      const previousDirectory = lastDirectoryRoot;
      lastDirectoryRoot = fileScope(root.session);
      closeFile();
      if (!hosted && lastDirectoryRoot && lastDirectoryRoot === previousDirectory) {
        if (browser.page()?.kind === 'terminal') browser.navigate({kind:'home'});
        else browser.refresh();
      } else resetBrowserFolder(root);
      endRename();
      jumpTurn = null;
      setStatus(selected.reply.error || '');
      input.value = selected.reply.text;
      setSearch(false);

      drawTaskSummary();
      renderChats();
      renderSessionButtons();
      renderHeader();
      renderSession();
      if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
      else renderTrays();
      await watchTask();
    } catch (error) {
      if (version === switchingTask && source === location.href) {
        if (draft && [403,404].includes(error.status)) unavailableConversation();
        else setStatus(error.message);
      }
    } finally {
      if (locations === controller) locations = null;
    }
  }

  function drawTaskSummary() {
    setDate();
    $('summary').hidden = !root.session.objective;
    $('summary-body').replaceChildren(...(root.session.objective
      ? [prose(root.session.objective, '', root.session.objective, 'Read full summary')] : []));
  }

  function startTaskDetails(task) {
    if (task.workspaceScheduled) return;
    task.workspaceScheduled = true;
    // Give the bounded transcript its own paint before work that reads the task tree.
    requestAnimationFrame(() => setTimeout(() => {
      if (task !== root) return;
      task.workspaceReady = true;
      void refreshWorkflow(task);
      refreshUsage(task);
      if (browsingContext === 'chat' && browser.page()?.kind === 'files') browser.refresh();
      else void loadFiles();
      if (hosted) void loadAudience(task);
    }, 0));
  }

  async function loadAudience(task) {
    if (task !== root || task.audienceWatch) return;
    const watch = task.audienceWatch = new AbortController();
    const id = task.session.session_id;
    let revision;
    try {
      while (task === root && !watch.signal.aborted) {
        const query = revision ? '?after='+encodeURIComponent(revision) : '';
        const access = await live.json('/sessions/'+id+'/audience'+query, undefined, watch.signal);
        if (task !== root || watch.signal.aborted) return;
        if (revision && revision === access.revision) continue;
        if (access.readers !== null && !Array.isArray(access.readers)) throw new Error('Could not read the chat members.');
        revision = access.revision;
        task.audience = access.readers ?? access.members;
        readers = access.readers?.map(row => row.subject).filter(id => id !== state.name) ?? null;
        task.audienceReady = true;
        const item = tasks.get(id);
        if (item) item.human_count = chatMembers().length;
        renderPeople();
        renderChats();
        restoreAnchor(renderThread);
        refreshMentionMenu?.();
        if (!revision) return;
      }
    } catch (error) {
      if (task === root && !watch.signal.aborted) {
        if (!task.audienceReady) setStatus(error.message);
        if (!error.status || error.status >= 500) setTimeout(() => loadAudience(task), 2500);
      }
    } finally { task.audienceWatch = null; }
  }

  function refreshWorkflow(task = root) {
    if (!task || task !== root) return;
    if (task.workflowPending) return task.workflowPending;
    task.workflowPending = live.json(`/sessions/${task.session.session_id}/workflow`).then(({inspection}) => {
      if (task !== root) return;
      const previousSize = sessions.size;
      const oldBranch = selected?.branch;
      const oldName = selected?.name;
      const hadFiles = hasChatFiles();
      mergeWorkflow(inspection.nodes);
      if (hadFiles !== hasChatFiles()) {
        if (browsingContext === 'chat') {
          files.resetListing();
          resetBrowserFolder(task);
          renderTrays();
        }
        renderHeader();
        renderPeople();
      }
      if (sessions.size !== previousSize) void watchTask();
      drawTaskSummary();
      drawModel();
      drawUsage();
      renderSessionButtons();
      if (sessions.size !== previousSize || selected?.name !== oldName || selected?.branch !== oldBranch) {
        renderSession();
      }
      updateComposer();
    }).catch(error => { if (task === root) setStatus(error.message); })
      .finally(() => {
        task.workflowPending = null;
        if (task.workflowAgain && task === root) {
          task.workflowAgain = false;
          void refreshWorkflow(task);
        }
      });
    return task.workflowPending;
  }

  let workflowTimer;
  function watchTask() {
    if (!selected) return;
    const watching = textOnly ? new Set([root, selected]) : sessions.values();
    if (textOnly) {
      for (const [view, stream] of streams) {
        if (watching.has(view)) continue;
        stream.controller.abort();
        streams.delete(view);
        view.streamStatus = '';
      }
    }
    let addedChild = false;
    connectionStatus = selected.streamStatus || 'Connecting…';
    drawStatus();
    for (const view of watching) {
      if (streams.has(view)) continue;
      const controller = new AbortController();
      const {signal} = controller;
      const receive = (event, historical = false) => {
        if (signal.aborted) return;
        if (!historical) view.cursor = Math.max(view.cursor ?? 0, event.seq_id);
        if (view.eventIds.has(event.event_id)) return;
        const type = kind(event);
        const payload = event.payload[type];
        const activeBranch = event.branch_id === view.branch;
        const turnEnded = type === 'TurnFinished' && !['awaiting_input','awaiting_approval'].includes(payload.status);
        const reply = replies.get(replyCacheKey(view.session.session_id,event.branch_id));
        const pending = reply?.pendingPost;
        if (replyScope && pending && pending.branch === event.branch_id &&
            ['MessageAppended','SessionQueuedMessageEnqueued'].includes(type) &&
            payload.message.message_id === pending.id) {
          pending.confirmed = true;
          reply.pendingPost = null;
          finishReply(reply, pending);
        }
        if (type === 'MessageAppended') revealConversation(view.session.session_id);
        if (!historical && type === 'MessageAppended' && view === selected) requestAnimationFrame(markVisible);
        if (!historical && event.seq_id >= (view.agentStatusSeq ?? 0)) {
          const label = eventLabel(event);
          if (label) {
            view.agentStatus = label;
            view.agentStatusSeq = event.seq_id;
            renderSessionButtons();
          }
        }
        if (!historical && ['CompletionRequested','CompletionFinished','TurnFinished','SessionSpawned','BudgetConfigured'].includes(type)) {
          refreshUsage(root,250);
        }
        if (!historical && ['ToolCallRequested','RelatedSessionMessageRecorded','ToolApprovalResolved','TurnFinished'].includes(type)) {
          clearTimeout(workflowTimer);
          const task = root;
          workflowTimer = setTimeout(() => { if (task === root) void refreshWorkflow(task); },400);
        }
        if (type === 'OperatorCommandRecorded' && payload.command_type === 'rename') {
          // The session record is authoritative, including when replaying historical commands.
          void syncChatNames();
          return;
        }
        if (type === 'SessionSettingsUpdated') {
          if (payload.settings_revision_id >= view.session.settings_revision_id) {
            Object.assign(view.session, {connection_id:payload.connection_id, model_id:payload.model_id, provider_endpoint:payload.provider_endpoint,
              settings_revision_id:payload.settings_revision_id});
            if (!historical && view === selected) drawModel();
          }
          return;
        }
        if (activeBranch) {
          if (type === 'TurnStarted') view.activeTurn = event.turn_id || payload.turn_id;
          if (type === 'TurnFinished' && view.activeTurn === (event.turn_id || payload.turn_id)) view.activeTurn = null;
          if (!historical && selected === view && (type === 'TurnStarted' || type === 'TurnFinished')) drawActivity();
          const status = agentActivity(view.activity || '', event);
          const retryAt = type === 'CompletionChunk' ? event.attributes?.['belltower.provider.retry_at_ms']
            : ['TurnStarted','TurnFinished','CompletionRequested','CompletionFinished','SessionError','ContextCompacted'].includes(type)
              ? undefined : view.retryAt;
          const retryReason = type === 'CompletionChunk' ? event.attributes?.['belltower.provider.retry_reason']
            : retryAt == null ? undefined : view.retryReason;
          if (view.activity !== status || retryAt !== view.retryAt || retryReason !== view.retryReason) {
            view.retryReason = retryReason;
            view.retryAt = retryAt;
            view.activity = status;
            if (!historical && view === selected) drawActivity();
          }
        }
        if (type === 'CompletionChunk') {
          if (payload.deltas.some(d => d.Finished || d.OpenToolCall || d.AppendToolCallArguments)) {
            view.events.push(event);
            view.eventIds.add(event.event_id);
          }
          if (historical || !activeBranch || isContextMaintenance(payload.llm_call_ordinal)) return;
          const call = view.liveCall;
          view.partial = appendChunk(view.partial, event, call?.turn === event.turn_id && call.ordinal === payload.llm_call_ordinal ? call.model : undefined);
          if (!view.partial) return;
        } else if (type === 'SessionParticipantsRecorded') {
          view.names = payload.participants;
          if (!historical) view.dirty = true;
        } else if (!recordedTags.has(type)) return;
        else {
          view.events.push(event);
          view.eventIds.add(event.event_id);
          view.dirty = true;
          const primaryRequest = activeBranch && type === 'CompletionRequested' && !isContextMaintenance(payload.llm_call_ordinal);
          if (primaryRequest) {
            view.liveCall = {turn:event.turn_id, ordinal:payload.llm_call_ordinal, model:callModel(payload)};
          }
          if (!historical && type === 'SessionSpawned' && !sessions.has(payload.child_session_id)) {
            if (root.workflowPending) root.workflowAgain = true;
            else void refreshWorkflow();
          }
          if (activeBranch && (type === 'TurnStarted' || type === 'TurnFinished' || primaryRequest || type === 'SessionError'
              || (type === 'MessageAppended' && payload.message.role === 'Assistant'))) view.partial = null;
          updateToolRequests(view, event);
          if (type === 'ToolExecutionFinished' && !historical) {
            clearTimeout(fileTimer);
            fileTimer = setTimeout(loadFiles, 500);
          }
          if (!historical && queueNeedsRefresh(view, event)) {
            void refreshQueueAnchor(view).then(changed => {
              if (!changed) return;
              view.blocks = chatBlocks(view);
              if (selected === view && !view.searchContext) restoreAnchor(renderThread);
            }).catch(error => { if (selected === view) setStatus(error.message); });
          }
          if (type === 'TurnFinished') {
            view.ask = payload.status === 'awaiting_input' ? [...view.tools.values()].reverse().find(
              tool => tool.turn_id === event.turn_id && tool.payload.ToolCallRequested.tool_name === 'ask') : null;
          }
          if (turnEnded) {
            for (const [id, approval] of view.approvals) {
              if (approval.turn_id === event.turn_id) view.approvals.delete(id);
            }
          }
        }
        if (historical || needsRender || (view !== selected && type === 'CompletionChunk')) return;
        needsRender = true;
        requestAnimationFrame(() => {
          needsRender = false;
          const redraw = selected?.dirty;
          for (const candidate of sessions.values()) {
            if (!candidate?.dirty) continue;
            candidate.blocks = chatBlocks(candidate);
            candidate.dirty = false;
          }
          const follow = !selected?.searchContext && !$('search').value.trim() && nearLatest();
          if (redraw) renderPeople();
          if (selected?.searchContext) renderLiveActions();
          else if (redraw) {
            if (follow) renderThread();
            else restoreAnchor(renderThread);
          } else renderPartial();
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
      async function recent() {
        if (view.cursor != null) return true;
        view.recentError = null;
        const id = view.session.session_id;
        try {
          const [page, location] = await Promise.all([
            view.chat.window(null, signal),
            view.branch ? null : live.json('/sessions/'+encodeURIComponent(id)+'/location', undefined, signal)
          ]);
          if (signal.aborted) return false;
          if (location) setViewBranch(view,location.active_branch_id);
          for (const event of mergeChatEvents(page.context, page.events)) receive(event, true);
          view.cursor = page.cursor ?? 0;
          applyQueueWindow(view, page);
          view.older = page.older;
          view.partial = snapshotPartial(page.partial, view.liveCall);
          if (view.partial) view.activity = view.partial.text ? 'Writing' : (view.partial.reasoning || view.partial.summary ? 'Thinking' : view.activity);
          view.blocks = chatBlocks(view);
          view.dirty = false;
          if (selected === view) {
            const follow = nearLatest();
            renderSession();
            if (jumpTurn) jumpToTurn();
            else if (follow) thread.scrollTop = thread.scrollHeight;
            updateLatest();
          }
          markVisible();
          return true;
        } catch (error) {
          if (signal.aborted) return false;
          view.recentError = error.message;
          streams.delete(view);
          statusChanged('Chat history unavailable');
          if (selected === view) renderThread();
          return false;
        }
      }
      streams.set(view,{controller, receive, statusChanged});
      view.recentReady = recent();
      if (view === root || textOnly) {
        void view.recentReady.then(ready => {
          if (ready && !signal.aborted) return live.watch(view.session.session_id, view.cursor, signal, receive, statusChanged);
        });
      } else addedChild = true;
    }
    const task = root;
    if (addedChild) {
      // Keep the previous stream live while new snapshots load. Restart from
      // the latest applied positions, including events received during loading.
      const children = [...sessions.values()].filter(view => view !== task);
      const version = task.subscription = Promise.all(children.map(view => view.recentReady));
      void version.then(() => {
        if (root !== task || version !== task.subscription) return;
        const cursors = new Map(children.filter(view => streams.has(view)).map(view => [view.session.session_id,view.cursor]));
        childStream?.abort();
        if (!cursors.size) return;
        childStream = new AbortController();
        return live.watch(task.session.session_id, cursors, childStream.signal,
          event => streams.get(sessions.get(event.session_id))?.receive(event),
          status => { for (const id of cursors.keys()) streams.get(sessions.get(id))?.statusChanged(status); });
      });
    }
    const opening = selected.recentReady;
    void opening?.then(ready => { if (ready && task === root) startTaskDetails(task); });
    return opening;
  }

  function chatBlocks(view, events = view.events, sources = view.reports) {
    return conversation(events, display, sources, live ? view.queueHead ?? null : undefined);
  }

  function addChatPage(view, page) {
    view.events = mergeChatEvents(page.context, page.events, view.events)
      .filter(event => recordedTags.has(kind(event)) || kind(event) === 'CompletionChunk');
    view.eventIds = new Set(view.events.map(event => event.event_id));
    view.older = page.older;
    view.blocks = chatBlocks(view);
  }

  function restoreAnchor(paint) {
    const origin = thread.getBoundingClientRect().top;
    const anchor = [...thread.children].find(el => el.dataset.record && el.getBoundingClientRect().bottom >= origin);
    const top = anchor?.getBoundingClientRect().top;
    paint();
    const replacement = anchor && (thread.querySelector('[data-record="'+CSS.escape(anchor.dataset.record)+'"]')
      || (anchor.dataset.event && thread.querySelector('[data-event-ids~="'+CSS.escape(anchor.dataset.event)+'"]')));
    if (replacement) thread.scrollTop += replacement.getBoundingClientRect().top - top;
  }

  async function olderMessages(view) {
    const history = view?.searchContext || view;
    if (history?.older == null || history.loadingOlder) return;
    history.loadingOlder = true;
    try {
      const page = await view.chat.window(history.older);
      if (sessions.get(view.session.session_id) !== view || (history !== view && history !== view.searchContext)) return;
      if (page.older != null && page.older >= history.older) throw new Error('The history cursor did not advance.');
      addChatPage(history, page);
      history.historyError = false;
      if (selected !== view || history !== (view.searchContext || view)) return;
      restoreAnchor(() => { renderPeople(); renderThread(); });
    } catch (error) {
      history.historyError = true;
      if (selected === view && history === (view.searchContext || view)) {
        setStatus(error.message);
        restoreAnchor(renderThread);
      }
    } finally { history.loadingOlder = false; }
    if (jumpTurn && selected === view && !history.historyError) jumpToTurn();
  }
  const latest = $('jump-latest');
  const nearLatest = () => thread.scrollHeight - thread.scrollTop - thread.clientHeight < 40;
  function updateLatest() { latest.hidden = !selected?.searchContext && nearLatest(); }
  latest.onclick = () => {
    if (selected?.searchContext) setSearch(false);
    thread.scrollTop = thread.scrollHeight;
    thread.focus({preventScroll:true});
    updateLatest();
  };
  new ResizeObserver(updateLatest).observe(thread);
  thread.addEventListener('toggle', updateLatest, true);
  let lastScrollTop = 0;
  function requestEarlier(scrollUp) {
    const view = selected?.searchContext || selected;
    if (scrollUp && thread.scrollTop < 32 && !view?.historyError && !chatSearch?.active) void olderMessages(selected);
  }
  thread.addEventListener('scroll', () => {
    updateLatest();
    requestEarlier(thread.scrollTop < lastScrollTop);
    lastScrollTop = thread.scrollTop;
  });
  thread.addEventListener('wheel', event => requestEarlier(event.deltaY < 0), {passive:true});

  async function operation(path, body) {
    try {
      await live.json(path, body);
      setStatus('');
    } catch (error) {
      setStatus(error.message);
    }
  }

  let actionsKey, inboxBusy = false, childRequests = [];
  const actionOriginals = new WeakMap();
  function reviewAction(events, row, label) {
    const waiting = events.filter(event => event?.deferred && !actionOriginals.has(event));
    if (!waiting.length) return false;
    const load = button(label, async () => {
      load.disabled = true;
      try {
        const originals = await Promise.all(waiting.map(exactEvent));
        waiting.forEach((event, index) => actionOriginals.set(event, originals[index]));
        renderLiveActions();
      } catch (error) { setStatus(error.message); }
      finally { load.disabled = false; }
    }, 'text-button');
    row.append(load);
    return true;
  }
  const actionEvent = event => actionOriginals.get(event) ?? event;
  async function refreshChildRequests() {
    if (!live || !root || sessions.size < 2 || textOnly || document.hidden || $('workspace').hidden || inboxBusy) return;
    const target = root;
    inboxBusy = true;
    try {
      const events = await live.json('/sessions/' + target.session.session_id + '/approvals');
      if (root === target) {
        // Keep a loaded decision available while the inbox polls for new work.
        childRequests = events.filter(event => event.session_id !== target.session.session_id)
          .map(event => childRequests.find(item => item.event_id === event.event_id) ?? event);
        renderSessionButtons();
        renderLiveActions();
      }
    } catch (error) { if (root === target && error.status !== 401) setStatus(error.message); }
    finally { inboxBusy = false; }
  }
  const missingCalls = new WeakMap();
  function approvalCall(event) {
    const approval = actionEvent(event);
    const id = approval.attributes?.['tool.request_event_id'];
    if (!id || textOnly) return;
    const call = sessions.get(event.session_id)?.tools.get(id);
    // The child inbox can arrive before its stream, and provider call IDs
    // can repeat even within a turn. Load only the immutable referenced event.
    if (call?.event_id === id) return call;
    if (!missingCalls.has(approval)) {
      missingCalls.set(approval, {session_id:event.session_id, event_id:id, deferred:true});
    }
    return missingCalls.get(approval);
  }
  function renderLiveActions() {
    const container = $('live-actions');
    const approvals = [...(selected?.approvals?.values() || [])].filter(event => event.branch_id === selected.branch);
    if (selected === root) approvals.push(...childRequests.filter(e => sessions.get(e.session_id)?.branch === e.branch_id));
    const ask = selected?.ask?.branch_id === selected?.branch ? selected?.ask : null;
    const requestEvents = approvals.flatMap(event => [event, approvalCall(event)]).concat(ask || []);
    const key = selected?.session.session_id + ':' + requestEvents.filter(Boolean).map(event =>
      event.event_id + (event.deferred && !actionOriginals.has(event) ? ':deferred' : '')).join();
    if (actionsKey === key) return;
    actionsKey = key;
    container.replaceChildren();
    container.hidden = !approvals.length && !ask;
    if (textOnly) {
      if (approvals.length) container.append(element('p', 'Waiting for the host owner to review the tool request.'));
      if (ask) container.append(element('p', 'Waiting for the host owner to answer the agent’s question.'));
      return;
    }
    for (const event of approvals) {
      const request = actionEvent(event).payload.ToolApprovalRequested;
      const {call_id, tool_name} = request;
      const sessionPath = `/sessions/${event.session_id}`;
      const approvingView = sessions.get(event.session_id);
      const call = approvalCall(event);
      const row = element('div', null, 'live-action');
      row.append(element('strong', `${approvingView === selected ? "Approval requested" : approvingView.name + " requests approval"} · ${tool_name}`));
      container.append(row);
      if (reviewAction([event, call], row, 'Review tool request')) continue;
      const args = actionEvent(call)?.payload.ToolCallRequested.arguments ?? request.snapshot?.redacted_arguments_preview;
      approvalControls(row,tool_name,args,async (approved,automatic) => {
        try {
          await live.json(sessionPath+'/approve', {
            call_id, tool_name, request_seq:event.seq_id, automatic_for_chat:automatic,
            decision:{[approved ? 'Approved' : 'Denied']:{decided_at:wireTime(),
              decided_by:state.name, scope:'Once', source:{kind:'human'}}}
          });
          childRequests = childRequests.filter(request => request.event_id !== event.event_id);
          renderLiveActions(); setStatus('');
        } catch (error) {
          setStatus(error.status === 404 ? 'This approval has already been resolved.' : error.message);
        }
      },approvingView === selected ? 'Always approve in this chat' : 'Always approve for this agent');
    }
    if (ask) {
      const form = element('form', null, 'live-action');
      container.append(form);
      if (reviewAction([ask], form, 'Load question')) return;
      const {call_id, arguments:args} = actionEvent(ask).payload.ToolCallRequested;
      questionControls(form,args,response => operation('/sessions/'+ask.session_id+'/answer',
        {call_id, request_seq:ask.seq_id, participant:state.name, response}));
    }
  }

  function openSetup(agent) {
    if (textOnly) return;
    const form = $('setup-form');
    const dialog = $('setup-dialog');
    const submit = $('submit-setup');
    const parent = root;
    form.reset();
    $('setup-limits').open = false;
    $('setup-descendants-field').hidden = !agent;
    const inherited = agent ? budgetScopes(parent?.usage, parent?.session.session_id, true) : [];
    $('setup-inherited-limits').hidden = !inherited.length;
    $('setup-inherited-limits').textContent = inherited.map(scope => `Inherited · ${scopeLimit(scope)}`).join(' · ');
    $('setup-title').textContent = agent ? 'New subagent' : 'New chat';
    submit.textContent = agent ? 'Start subagent' : 'Create chat';
    $('setup-error').textContent = '';
    $('directory-label').hidden = agent;
    $('setup-directory').hidden = agent;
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
    let creation;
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
        const limits = readLimits('setup-');
        const budget = Object.keys(limits).length ? limits : undefined;
        if (agent) {
          if (root !== parent) throw new Error('Reopen the chat to start a subagent.');
          const {child_session:child} = await live.json(`/sessions/${parent.session.session_id}/spawn`, {
            participant:state.name, parent_branch_id:parent.branch, objective, display_name:display_name || null, budget,
            max_descendants: $('setup-descendants').value === '' ? undefined : $('setup-descendants').valueAsNumber
          });
          await refreshWorkflow(parent);
          refreshUsage(parent);
          if (root === parent && sessions.has(child.session_id)) select(child.session_id);
          if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
        } else {
          const request = {
            project_root:$('setup-directory').value.trim(), display_name:display_name || 'New chat', objective:objective || null,
            connection_id, model_id, approval_mode:'prompt', budget
          };
          const signature = JSON.stringify(request);
          if (creation?.signature !== signature) creation = {id:messageId(), signature};
          const {session:created} = await live.json('/sessions', {request_id:creation.id, ...request});
          tasks.set(created.session_id, created);
          await openLiveTask(created.session_id,'push');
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

  function hostId() {
    return hosted?.host_owner?.subject || hosted?.spaces.find(space => space.id === hosted.space)?.owner || state.name;
  }

  function presence(summary, ids) {
    const host = hostId();
    const others = ids.filter(id => id !== host);
    const label = 'Members ('+ids.length+')';
    const description = [display(host)+' (host)', ...others.map(memberLabel)].join(', ');
    summary.setAttribute('aria-label', label);
    summary.setAttribute('aria-description', description);
    summary.title = description;
    const face = id => {
      const node = avatar(id);
      node.title = memberLabel(id)+(id === host ? ' · Host' : '');
      return node;
    };
    const badge = element('span',null,'host-label');
    badge.append(element('span',display(host)+' · ','host-name'),'Host');
    summary.replaceChildren(face(host),badge,...others.slice(0,3).map(face));
    if (others.length > 3) summary.append(element('span','+'+(others.length-3)));
  }

  function countBadges(humans, agents) {
    for (const [id, count, label, show] of [
      ['chat-group',humans,'people',humans > 1],
      ['chat-agent',agents,agents === 1 ? 'agent' : 'agents',agents > 0],
    ]) {
      const marker = $(id);
      marker.hidden = !activeChat || !show;
      marker.title = count+' '+label;
      marker.setAttribute('aria-label',marker.title);
      marker.querySelector('span').textContent = humans > 1 || count > 1 ? count : '';
    }
  }

  function renderPeople() {
    const current = hosted?.spaces.find(space => space.id === hosted.space);
    const label = personal || hosted?.device ? 'This Mac' : hosted?.host_name || current?.name || preview?.current.name || location.host;
    const operator = hosted?.host_owner?.subject ?? current?.owner;
    const owner = operator === accountId || personal || hosted?.device ? 'You' :
      hosted?.host_owner?.name || current?.owner_name || hosted?.members.find(m => m.subject === operator)?.name || operator;
    for (const caption of [$('chat-workspace-label'),$('dm-workspace-label')]) {
      caption.textContent = label;
      caption.previousElementSibling.querySelector('use').setAttribute('href',hosted && !hosted.device ? '#i-globe' : '#i-computer');
    }
    if (directContact) presence($('dm-members'), [...new Set([state.name,directContact])]);
    $('account-menu-workspace').textContent = $('account-space').textContent = label;
    const path = selected?.session.project_root || root?.session.project_root || mode.project_root;
    $('chat-workspace-label').title = owner === 'You' ? 'Hosted by you' : owner ? 'Hosted by '+owner : label;
    if (!guest && chatOnly()) {
      $('chat-workspace-label').title += ' · Start a new chat with a folder to use tools.';
    }
    $('chat-folder').hidden = textOnly || !path || chatOnly();
    $('chat-folder').disabled = textOnly;
    $('chat-folder').querySelector('span').textContent = path === '/workspace' ? 'Chat folder' : path?.split('/').pop() || '/';
    const locked = mode.sandbox && !current?.host_folders && (!desktopFolders || path?.startsWith('/workspace'));
    $('chat-folder').querySelector('use').setAttribute('href',locked ? '#i-locked-folder' : '#i-folder');
    $('chat-folder').title = (locked ? 'Isolated folder · ' : 'Folder · ')+(path || '');
    $('folder-menu').querySelector('strong').textContent = path || '';
    $('invite-members').hidden = !workspaceActions?.invite;
    const chat = !live && localChat();
    const names = hosted ? (selected ? chatMembers().map(member => member.subject) : []) :
      chat ? (chat.audience == null ? roster() : [...new Set([state.name,...chat.audience])]) :
      [...new Set([...Object.keys(rootNames), ...[...sessions.values()].flatMap(view => view.blocks
        .filter(block => block.role === 'User' && block.author).map(block => block.author))])];
    if (live && !hosted && !names.includes(state.name)) names.push(state.name);
    const members = selected && !peopleOnly() ? [...sessions.values()] : [];
    $('task-people').hidden = !activeChat;
    const host = hostId();
    const hostIndex = names.indexOf(host);
    if (hostIndex > 0) names.unshift(...names.splice(hostIndex,1));
    countBadges(names.length, members.length);
    const currentChat = tasks.get(activeChat);
    if (currentChat && members.length && members.length !== (currentChat.agent_count || 1)) {
      currentChat.agent_count = members.length;
      renderChats();
    }
    const key = JSON.stringify([names.map(id => [id, display(id)]), members.map(v => [v.session.session_id,v.name,v.session.model_id])]);
    if (key !== agentsKey) {
      agentsKey = key;
      people = names;
      $('humans').replaceChildren(...names.map(name => {
        const profile = profileButton(name, live && name === state.name);
        if (name === host) profile.append(element('small','Host','host-label'));
        if (!inbox || name === state.name || (hosted && !hosted.members.some(m => m.subject === name))) return profile;
        const row = element('div',null,'member-row');
        const message = button('Message',() => { $('task-people').open = false; enterDirect(name); },'text-button');
        message.setAttribute('aria-label','Direct message '+display(name)); row.append(profile,message); return row;
      }));
      presence($('participants'), names);
      $('agents').replaceChildren(...members.map(view => {
        const name = view === root ? 'Agent' : view.name;
        const id = view.session.session_id;
        const item = button(null, () => { $('task-people').open = false; select(id); }, 'sidebar-item');
        item.append(robot(), element('span', name));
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
  const folderMenu = dropdown($('folder-menu')), dmPeople = dropdown($('dm-people-menu'));
  $('chat-folder').onclick = event => folderMenu.open(event.currentTarget);
  $('browse-chat-folder').onclick = () => { folderMenu.close(); toggleDetails(true); browser.open(''); };
  $('invite-members').onclick = () => {
    $('task-people').open = false;
    const id = activeChat;
    if (id) workspaceActions?.invite?.({title:chatTitle(id), agent:!peopleOnly(), guestFiles:mode.sandbox && !chatOnly(), resolve:() => id});
  };
  $('dm-members').onclick = event => {
    const ids = [...new Set([state.name,directContact].filter(Boolean))];
    $('dm-people-menu').replaceChildren(...ids.map(id => profileButton(id,id === state.name)));
    dmPeople.open(event.currentTarget);
  };
  function avatar(name, identity = 'person:' + name) {
    return participantAvatar(display(name),identity);
  }

  function openProfile(name, own) {
    $('profile-card').replaceChildren(avatar(name), element('strong', display(name)),
      element('span', hosted ? name : own ? 'Local profile' : live ? 'Collaborator' : 'Recorded participant', 'profile-role'));
    $('profile-form').hidden = !own || Boolean(hosted);
    $('profile-account').hidden = !(own && hosted);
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

  let desktopAccount = mode.subject || '';
  function refreshProfile() {
    const name = display(state.name);
    displayAccount(name,avatar(state.name));
    $('account-id-row').hidden = !hosted && !desktopAccount;
    $('account-id').textContent = hosted?.account.orcid || hosted?.account.subject || desktopAccount;
    $('account-edit').hidden = Boolean(hosted || live);
    $('signout').hidden = !hosted || hosted.device;
  }
  bindAccountMenu((section,trigger)=>openSettings(section,trigger),drawUsage);
  $('profile-account').onclick = () => { $('profile-dialog').close(); openSettings('account',$('my-profile')); };
  function clearReplyDrafts() {
    clearedWorkspaceDrafts = true;
    clearStoredWorkspaceDrafts();
    for (const reply of replies.values()) {
      reply.text = '';
      delete reply.attachment;
      delete reply.checking;
      delete reply.missingImage;
      delete reply.pendingPost;
    }
    input.value = '';
    updateComposer();
  }
  $('signout').addEventListener('signedout', clearReplyDrafts);
  $('signout').addEventListener('submit', event => {
    // Routed browser logout waits for the server before discarding drafts.
    if (!event.defaultPrevented) clearReplyDrafts();
  });
  $('account-edit').onclick = () => openProfile(state.name,true);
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
    save();
    refreshProfile();
    renderSessionButtons();
    renderPeople();
    inbox?.directory();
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
  function unavailableConversation() {
    if (guest) { location.replace(workspacePath); return; }
    const url = new URL(location.href);
    url.searchParams.delete('task'); url.hash = 'new-chat';
    history.replaceState(null,'',url); showWorkspacePage(false);
    $('draft-status').textContent = 'This conversation is no longer available on this host.';
  }
  function showWorkspacePage(restoreTask) {
    let id;
    if (location.hash.startsWith('#dm/')) { try { id = decodeURIComponent(location.hash.slice(4)); } catch {} }
    if (location.hash.startsWith('#dm/') && (!inbox || !roster().includes(id))) return unavailableConversation();
    directContact = inbox && roster().includes(id) ? id : null;
    $('task-people').open = false; folderMenu.close(); dmPeople.close(); usageMenu.close();
    if (directContact) presence($('dm-members'), [...new Set([state.name,directContact])]);
    inbox?.show(directContact);
    $('direct-share').hidden = !directContact || !draft?.canShareWith(directContact);
    const composing = Boolean(draft && location.hash === '#new-chat');
    draft?.show(composing);
    if (composing && hosted && !loadingConnections) void loadConnections().catch(error => setStatus(error.message));
    refreshReasoning();
    const nextContext = directContact ? 'dm/'+directContact : composing ? 'draft' : 'chat';
    $('workspace').hidden = nextContext !== 'chat';
    if (browsingContext !== nextContext) {
      trays.leaveFocus();
      const previousContext = browsingContext;
      browsingContext = nextContext;
      files.resetListing(); ++folderRequest; terminals.hide(); closeFile();
      if (previousContext === 'chat') { chatDetailsOpen = trays.detailsOpen; returnBrowser = {task:activeChat,state:browser.detach()}; }
      if (nextContext === 'chat') {
        trays.detailsOpen = chatDetailsOpen;
        if (returnBrowser?.task === activeChat) browser.restore(returnBrowser.state);
        else browser.reset();
        returnBrowser = null;
        if (trays.detailsOpen) void loadFiles();
      } else { trays.detailsOpen = false; browser.reset(); }
    }
    $('browser-home').querySelector('[data-page=terminal]').hidden = !(live && !textOnly && !chatOnly() && root && browsingContext === 'chat');
    $('browser-home').querySelector('[data-page=graph]').hidden = !selected || browsingContext !== 'chat';
    renderChats(); renderTrays();
    markVisible();
    if (restoreTask && live && !location.hash) {
      const requested = new URL(location.href).searchParams.get('task');
      if (requested && (!root || requested !== activeChat)) void openLiveTask(requested);
    }
  }
  function enterDirect(id) {
    if (!inbox) return;
    ++switchingTask;
    const url = new URL(location.href);
    url.searchParams.delete('task');
    url.hash = 'dm/'+encodeURIComponent(id);
    if (url.href !== location.href) history.pushState(null,'',url);
    pageRoute();
    if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
  }
  function leaveConversationOverlay() {
    if (!directContact && location.hash !== '#new-chat' && $('settings-page').hidden) return;
    // A pending history.back() could restore another chat after a WebKit view resumes.
    const url = new URL(location.href);
    url.hash = '';
    history.replaceState(null,'',url);
    pageRoute();
  }
  function roster() {
    const ids = hosted ? hosted.members.map(person => person.subject) : (preview?.current.members ||
      [...sessions.values()].flatMap(v => [...Object.keys(v.names || {}),...v.blocks.filter(b => b.role === 'User' && b.author).map(b => b.author)]));
    return [...new Set([...ids,state.name])].sort((a,b) => display(a).localeCompare(display(b)) || a.localeCompare(b));
  }
  function memberLabel(id) {
    const name = display(id);
    return id !== accountId && hosted?.members.some(row => row.subject !== id && row.name === name) ? name+' · '+id : name;
  }
  $('direct-share').onclick = () => {
    const peer = directContact;
    if (!peer || !draft?.canShareWith(peer)) return;
    $('new-chat').click();
    draft.shareWith(peer);
  };
  if (!guest && !mode.host_folders && (hosted || !live)) inbox = directMessages({live,storageKey:directKey,roster,own:() => state.name,
    onActivity:() => syncChatNames(),
    name:memberLabel,avatar,enterToSend:() => state.enterToSend,onSelect:enterDirect,download:textOnly ? null : saveBlob,notices,onView:markVisible,
    render:(block,peer,readEvent) => messageRow(block, '', mentionOptions([...new Set([state.name,peer])]
      .map(subject => ({subject,name:display(subject)}))), readEvent && (event => readEvent(event.event_id)))});
  const {route:pageRoute, open:openSettings, accountChanged} = bindSettings({mode,live,showWorkspace:showWorkspacePage,
    hideWorkspace() {
      inbox?.show(null);
      if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
    }, loadApproval:loadApprovalSetting,
    modelCredentialsChanged() {
      live.invalidateModelCatalog();
      void loadConnections(true).catch(error => setStatus(error.message));
      if (personal) void personal.refresh().catch(error => setStatus(error.message));
      ++modelKeyRevision;
      refreshReasoning(); // The write may have completed after leaving Settings.
    }});
  async function loadApprovalSetting() {
    const view = selected, setting = $('chat-approval-setting'), checkbox = $('chat-auto-approve');
    setting.hidden = true;
    if (!live || !view || browsingContext !== 'chat' || textOnly) return;
    try {
      const enabled = await live.json(modePath(view));
      if (view !== selected) return;
      checkbox.checked = enabled; setting.hidden = false;
      checkbox.onchange = async () => {
        checkbox.disabled = true;
        try { checkbox.checked = await setApprovalMode(view,checkbox.checked); }
        catch (error) { checkbox.checked = !checkbox.checked; setStatus(error.message); }
        finally { checkbox.disabled = false; }
      };
    } catch (error) { setStatus(error.message); }
  }
  $('enter-to-send').onchange = () => { state.enterToSend = $('enter-to-send').checked; save(); };
  $('show-timestamps').onchange = () => {
    state.timestamps = $('show-timestamps').checked;
    applySettings();
    save();
  };

  const trays = bindChatTrays({browser,guest,unavailable:() => Boolean(directContact),
    initiallyOpen:!personal && !matchMedia('(max-width: 960px)').matches,
    refresh:() => { if (live) void loadFiles(); }});
  const {compactTrays,renderTrays,toggleSidebar,toggleDetails} = trays;
  let chatDetailsOpen = trays.detailsOpen;

  function localChat() {
    return state.chats.find(chat => chat.id === activeChat);
  }

  function revealConversation(id) {
    const chat = tasks.get(id);
    if (!chat?.empty) return;
    chat.empty = false;
    renderChats();
  }

  function renderChats() {
    const latest = chat => chat.messages?.at(-1)?.occurred_at || chat.created || '';
    const list = live ? [...tasks.values()].filter(s => !s.empty).map(s => s.session_id) : [
      ...(workspace.root ? [{id:workspace.root,updated:state.replies.at(-1)?.occurred_at || timestamp(root.session.updated_at).toISOString()}] : []),
      ...state.chats.map(chat => ({id:chat.id,updated:latest(chat)})),
    ].sort((a,b) => b.updated.localeCompare(a.updated)).map(chat => chat.id);
    const focused = document.activeElement;
    const focusId = $('chats').contains(focused) && focused.closest('.chat-row')?.dataset.id;
    $('chats').replaceChildren(...list.map(id => {
      const name = chatTitle(id), row = element('div',null,'chat-row'); row.dataset.id = id;
      if (live) {
        const summary = chatSummary(tasks.get(id));
        row.dataset.humanCount = id === activeChat && hosted && root?.audienceReady ? chatMembers().length : summary.humanCount;
        if (summary.accountTask) row.dataset.accountTask = 'true';
        row.dataset.agentCount = summary.agentCount;
        row.dataset.updated = summary.updated;
        row.dataset.folder = summary.folder;
      } else {
        const updated = id === workspace.root ? state.replies.at(-1)?.occurred_at || root.session.updated_at : latest(state.chats.find(chat => chat.id === id));
        row.dataset.updated = timestamp(updated).getTime() || 0;
      }
      row.slot = 'chat-'+id;
      if (tasks.get(id)?.people_only) row.dataset.peopleOnly = 'true';
      const item = button(name, () => {
        if (live) void openLiveTask(id,'push');
        else { leaveConversationOverlay(); openChat(id); }
      }, 'sidebar-item chat-item');
      markUnread(item, notices?.isUnread('chat/'+id));
      if (id === activeChat && !directContact && location.hash !== '#new-chat') item.setAttribute('aria-current','page');
      const more = button(null,event => showChatMenu(id,event.currentTarget),'icon-control chat-more');
      const icon = document.createElementNS('http://www.w3.org/2000/svg','svg');
      icon.setAttribute('class','glyph'); icon.setAttribute('aria-hidden','true');
      const use = document.createElementNS(icon.namespaceURI,'use'); use.setAttribute('href','#i-more');
      icon.append(use); more.append(icon);
      more.title = 'Actions for '+name; more.setAttribute('aria-label',more.title); more.setAttribute('aria-controls','chat-menu'); more.setAttribute('aria-expanded','false');
      row.append(item,more); return row;
    }));
    if (focusId) {
      const row = [...$('chats').children].find(row => row.dataset.id === focusId);
      row?.querySelector(focused.classList.contains('chat-more') ? '.chat-more' : '.chat-item')?.focus({preventScroll:true});
    }
  }

  function renderHeader() {
    const chat = live ? null : localChat();
    countBadges(root?.audienceReady ? people.length : tasks.get(activeChat)?.human_count || 1, peopleOnly() ? 0 : sessions.size);
    if (live) input.placeholder = personal ? 'Message the agent…' : textOnly ? (canMentionAgent() ? 'Message people or ask @agent to run tools…' : 'Message this chat…') :
      peopleOnly() ? 'Message a teammate…' : 'Ask the agent, or @mention a teammate…';
    $('title').disabled = !activeChat;
    $('title').textContent = activeChat ? chatTitle(activeChat) : 'Chats';
    $('recording').hidden = Boolean(live || chat);
    if (preview) {
      $('summary').hidden = !selected || !workspace.summary;
      $('checks-panel').hidden = !selected || !checks.length;
      $('archive').hidden = !selected || !workspace.hasArchive;
    }
    $('add-agent').hidden = !(live && !textOnly && !peopleOnly() && !chatOnly() && root?.branch);
    $('browser-home').querySelector('[data-page=terminal]').hidden = !(live && !textOnly && !chatOnly() && root && browsingContext === 'chat');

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
    if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
    else renderTrays();
    thread.scrollTop = selected ? (sessionPositions.get(id) ?? thread.scrollHeight) : thread.scrollHeight;
    if (focusInput) input.focus();
  }

  let loadingConnections;
  function loadConnections(refresh = false) {
    if (textOnly) return Promise.resolve([]);
    if (loadingConnections && !refresh) return loadingConnections;
    const pending = live.json('/connections'+(refresh && hosted ? '?refresh=true' : '')).then(({connections}) => {
      if (loadingConnections !== pending) return loadingConnections;
      live.connections = connections;
      $('browse-models').hidden = !connections.length;
      draft?.update(); drawModel();
      return connections;
    }).catch(error => {
      if (loadingConnections === pending) loadingConnections = null;
      throw error;
    });
    return loadingConnections = pending;
  }

  $('new-chat').hidden = guest;
  $('new-chat').onclick = async () => {
    if (guest) return;
    showNotifications(false);
    if (draft) {
      ++switchingTask;
      locations?.abort();
      if (location.hash !== '#new-chat') {
        const url = new URL(location.href);
        if (hosted) url.searchParams.set('space',hosted.space);
        url.searchParams.delete('task'); url.hash = 'new-chat';
        history.pushState(null,'',url);
      }
      if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
      pageRoute();
      return;
    }
    leaveConversationOverlay();
    if (live) {
      try { await loadConnections(); }
      catch (error) { setStatus(error.message); return; }
    }
    if (live) return openSetup(false);
    chooseAudience(roster().filter(id => id !== state.name), newLocalChat, display);
  };

  function newLocalChat(audience) {
    let chat = state.chats.find(item => !item.messages.length && !drafts.get(item.id)
      && JSON.stringify(item.audience ?? null) === JSON.stringify(audience));
    if (!chat) {
      chat = {id:messageId(), title:'New chat', messages:[], created:new Date().toISOString(), audience};
      state.chats.unshift(chat);
      save();
    }
    openChat(chat.id, true);
  }

  function setSearch(open) {
    $('search-bar').hidden = !open;
    $('show-search').setAttribute('aria-expanded', String(open));
    if (open) $('search').focus();
    else {
      $('search').value = ''; matchRecord = null;
      chatSearch?.reset();
    }
  }

  const chatSearch = live && bindChatSearch(async (view, result, signal) => {
    let original;
    const hit = view.events.find(event => event.event_id === result.event_id);
    if (hit) {
      if (hit.deferred) original = await view.chat.event(hit.event_id);
      if (signal.aborted) return;
      view.searchContext = null;
      view.searchFocus = {id:result.event_id, original};
    } else {
      const [page, exact] = await Promise.all([
        view.chat.window(result.seq_id, signal),
        view.chat.event(result.event_id)
      ]);
      if (signal.aborted) return;
      original = exact;
      const context = {events:[]};
      addChatPage(context, page);
      view.searchContext = context;
      view.searchFocus = {id:result.event_id, original};
    }
    renderThread();
    const target = thread.querySelector('.current-match');
    if (target) target.scrollIntoView({block:'center'});
    else {
      original ??= await view.chat.event(result.event_id);
      if (!signal.aborted) inspect('Search match', result.event_id, pretty(original));
    }
  }, (view, wasHistorical) => {
    if (view !== selected) return;
    if (wasHistorical) {
      renderThread();
      thread.scrollTop = thread.scrollHeight;
      updateLatest();
    } else restoreAnchor(renderThread);
  });

  $('show-search').onclick = async () => {
    if (chatMenu.visible()) {
      const id = menuId;
      chatMenu.close();
      if (activeChat !== id || location.hash) {
        if (live) await openLiveTask(id,'push');
        else { leaveConversationOverlay(); openChat(id); }
        if (activeChat !== id) return;
      }
      setSearch(true); return;
    }
    const filtered = Boolean($('search').value.trim());
    const record = matchRecord;
    setSearch($('search-bar').hidden);
    if (filtered && !live) {
      renderThread();
      if (record) thread.querySelector('[data-record="'+CSS.escape(record)+'"]')?.scrollIntoView({block:'center'});
    }
  };

  function moveMatch(direction) {
    if (live) { chatSearch.move(direction); return; }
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
      input.focus();
    }
  });

  function chatMentions() {
    const members = root?.audience ?? hosted?.members ?? people;
    if (mentionDirectory !== members || mentionAudience !== readers) {
      const visible = hosted ? chatMembers()
        : people.map(id => ({name:display(id),subject:id}));
      cachedMentions = mentionOptions(visible);
      mentionDirectory = members;
      mentionAudience = readers;
    }
    return cachedMentions;
  }

  function updateComposer() {
    const reply = selected?.reply;
    const {attachment,checking,missingImage,sending} = reply || {};
    const remove = $('remove-image');
    $('attach-image').hidden = !live || !selected?.branch;
    attachmentPreview(remove, checking || missingImage ? null : attachment);
    if (checking || missingImage) {
      const label = checking ? 'Preparing ' + checking.name : 'Reattach ' + missingImage.name;
      remove.hidden = false;
      remove.title = 'Remove ' + (checking || missingImage).name;
      remove.setAttribute('aria-label',remove.title);
      remove.replaceChildren(element('span',label),element('span','×'));
    }
    input.readOnly = desktopReplyDrafts && !selected?.branch;
    const pending = replyScope && reply?.pendingPost;
    const matches = !pending || (pending.branch === selected.branch && pending.text === input.value.trim() &&
      sameAttachment(pending.image, attachmentDescriptor(attachment)));
    const send = $('send-message');
    send.disabled = (!input.value.trim() && !attachment) ||
      (live && (!selected?.branch || sending || checking || missingImage || !matches));
    send.textContent = pending ? '↻' : '↑';
    send.title = pending ? 'Retry message' : 'Send message';
    send.setAttribute('aria-label',send.title);
    $('discard-reply-retry').hidden = !pending || sending;
    if (pending) drawStatus();
  }
  $('discard-reply-retry').onclick = () => {
    const {reply} = selected;
    if (reply.sending || !reply.pendingPost) return;
    const pending = reply.pendingPost;
    reply.pendingPost = null;
    finishReply(reply,pending);
    input.focus();
  };
  $('reply-enable-search').onclick = async event => {
    const control = event.currentTarget;
    control.disabled = true;
    const view = selected;
    try { await personal.enableSearch(); }
    catch (error) { if (selected === view) setStatus(error.message); }
    finally { control.disabled = false; }
  };
  $('image-file').onchange = async event => {
    const file = event.target.files[0], view = selected;
    event.target.value = '';
    if (!file || !view?.reply) return;
    const {reply} = view;
    const checking = reply.checking = {name:file.name};
    // Retain the previous digest when reattaching after a reload.
    const missing = reply.missingImage;
    storeReplyDraft(reply);
    updateComposer();
    try {
      const image = await imageInput(file);
      if (reply.checking !== checking) return;
      if (missing?.hash && (missing.hash !== image.hash || (missing.type && missing.type !== image.media_type)))
        throw new Error('Choose the original image or remove it from this draft.');
      reply.attachment = {name:file.name,image};
      if (replyScope && reply.pendingPost && sameAttachment(reply.pendingPost.image, attachmentDescriptor(reply.attachment)))
        reply.pendingPost.attachment = reply.attachment;
      delete reply.missingImage;
      reply.error = '';
    } catch (error) {
      if (reply.checking !== checking) return;
      reply.error = error.message;
      if (!reply.attachment) reply.missingImage = missing || checking;
    } finally {
      if (reply.checking === checking) {
        delete reply.checking;
        storeReplyDraft(reply);
        if (reply === selected?.reply) { setStatus(reply.error); updateComposer(); }
      }
    }
  };
  $('remove-image').onclick = () => {
    if (!selected?.reply) return;
    const {reply} = selected;
    delete reply.attachment;
    delete reply.checking;
    delete reply.missingImage;
    reply.error = '';
    storeReplyDraft(reply);
    setStatus('');
    updateComposer(); input.focus();
  };
  function editReply() {
    if (live && selected) {
      const {reply} = selected;
      reply.text = input.value;
      storeReplyDraft(reply);
    }
    updateComposer();
  }
  input.addEventListener('input', editReply);
  input.addEventListener('keydown', event => {
    if (!event.defaultPrevented && event.key === 'Enter' && !event.shiftKey && !event.isComposing && state.enterToSend) {
      event.preventDefault();
      if (!replyScope || !selected?.reply?.pendingPost) $('composer').requestSubmit();
    }
  });
  async function postLiveMessage(view, text, attachment, people, submission = view, {audienceRoot,beforeDispatch} = {}) {
    const participant = state.name, branch = view.branch;
    const pending = submission.pendingPost;
    if (!pending || pending.text !== text || pending.attachment !== attachment ||
        pending.participant !== participant || pending.branch !== branch) {
      // Resolve mentions once. A directory refresh must never redirect a human note to the agent.
      const parts = mentionParts(text, people);
      const outgoing = parts.map(part => part.target?.token ?? part.text).join('');
      const agent = mentionsAgent(outgoing);
      const human = tasks.get(view.session.session_id)?.people_only;
      if (human && agent) throw new Error('There is no AI agent in this chat.');
      if (textOnly && !guestAgent(view.session.session_id) && agent) throw new Error('Your invitation allows messages to people only.');
      const chat = human || (!agent && (textOnly || addressesPerson(parts)));
      if (audienceRoot && hosted && !agent && !chat && text.trimStart().startsWith('@')) {
        // A name may be unique in this chat even when it is ambiguous in the workspace.
        if (!audienceRoot.audienceReady) {
          void loadAudience(audienceRoot);
          throw new Error('Wait for the chat members to load, then send again.');
        }
        const aliases = hosted.members.flatMap(member => mentionOptions([member]));
        if (addressesPerson(mentionParts(text,aliases))) throw new Error('Choose a person from the chat’s mention menu.');
      }
      const suggestTitle = Boolean(outgoing && !view.session.parent_session_id && (!audienceRoot ||
        (!view.session.display_name || view.session.display_name === 'New chat') && !view.blocks.some(b => b.role === 'User')));
      submission.pendingPost = {text, attachment, participant, branch, chat, outgoing, id:messageId(), at:wireTime(), suggestTitle};
    }
    const dispatched = submission.pendingPost;
    const {id, at, chat, outgoing, suggestTitle} = dispatched;
    if (!chat && textOnly && !guestAgent(view.session.session_id)) throw new Error('This host only allows messages to people.');
    beforeDispatch?.(dispatched);
    const path = '/sessions/'+view.session.session_id;
    if (chat) {
      await live.json(path+'/chat', {branch_id:branch, message_id:id, participant, text:outgoing, ...(attachment ? {images:[attachment.image]} : {})});
    } else {
      await live.json(path+'/message'+(suggestTitle ? '?auto_title=true' : ''), {branch_id:branch, message:{role:'User', message_id:id, created_at:at, participant,
        parts:[...(outgoing ? [{Text:{text:outgoing}}] : []), ...(attachment ? [{Image:{image:attachment.image}}] : [])]}})
        .catch(error => {
          if (error.code === 'message_dropped' && submission.pendingPost === dispatched) submission.pendingPost = null;
          throw error;
        });
    }
    if (submission.pendingPost === dispatched) submission.pendingPost = null;
    revealConversation(view.session.session_id);
  }
  function finishReply(reply, pending) {
    if (reply.text.trim() === pending.text) reply.text = '';
    if (reply.attachment === pending.attachment) delete reply.attachment;
    if (sameAttachment(reply.missingImage, pending.image)) delete reply.missingImage;
    reply.error = '';
    storeReplyDraft(reply);
    if (selected?.reply === reply) {
      input.value = reply.text;
      setStatus('');
      updateComposer();
    }
  }
  $('composer').onsubmit = async event => {
    event.preventDefault();
    const text = input.value.trim();
    const attachment = selected?.reply?.attachment;
    if (!text && !attachment) return;
    if (live) {
      const view = selected;
      if (!view?.branch || view.reply.sending || view.reply.checking || view.reply.missingImage) return;
      const {reply,branch} = view;
      const pending = replyScope && reply.pendingPost;
      if (pending && (pending.branch !== view.branch || pending.text !== text ||
          !sameAttachment(pending.image, attachmentDescriptor(attachment)))) return;
      let dispatched;
      reply.sending = true;
      reply.error = '';
      setStatus('');
      updateComposer();
      try {
        const audienceRoot = root, mentions = chatMentions();
        if (personal && !reply.pendingPost) await personal.prepare(view.session.connection_id);
        if (view.branch !== branch) throw new Error('The chat branch changed. Review your draft before sending.');
        await postLiveMessage(view, text, attachment, mentions, reply, {
          audienceRoot,
          beforeDispatch(post) {
            dispatched = post;
            post.image = attachmentDescriptor(attachment);
            storeReplyDraft(reply);
          },
        });
        if (!dispatched.confirmed) finishReply(reply,dispatched);
      } catch (error) {
        // A committed message or queue entry may arrive before the failed HTTP reply.
        if (!dispatched || reply.pendingPost === dispatched || error.code === 'message_dropped') {
          // A validation, permission or size rejection of the first POST leaves
          // an editable draft. Rejection of a retry cannot resolve the first POST.
          if (dispatched && !pending && [400,403,413].includes(error.status)) reply.pendingPost = null;
          reply.error = error.message;
          if (selected?.reply === reply) setStatus(reply.error);
        }
      } finally {
        reply.sending = false;
        storeReplyDraft(reply);
        if (selected?.reply === reply) updateComposer();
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
    if (live && selected) selected.reply.text = input.value;
    selected = next;
    if (next.dirty) {
      next.blocks = chatBlocks(next);
      next.dirty = false;
    }
    if (live) {
      input.value = selected.reply.text;
      setStatus(selected.reply.error || '');
    }
    jumpTurn = turn;
    if (turn) { next.searchContext = null; next.searchFocus = null; }
    setSearch(false);
    renderSession();
    if (compactTrays.matches && trays.sidebarOpen) toggleSidebar(false);
    if (live) watchTask();
    markVisible();
    if (turn) jumpToTurn();
    else thread.scrollTop = sessionPositions.get(id) ?? thread.scrollHeight;
  }

  function jumpToTurn() {
    const target = thread.querySelector(`[data-turn="${CSS.escape(jumpTurn)}"]`);
    if (!target) {
      if (selected?.older != null && !selected.historyError) void olderMessages(selected);
      return;
    }
    target.scrollIntoView({block:'start'});
    jumpTurn = null;
  }

  const exactEvent = event => sessions.get(event.session_id).chat.event(event.event_id);
  const eventEvidence = (event, label) => evidence(event, label, exactEvent);

  async function inspectAssignment(sessionId, eventId, index) {
    const title = 'Assignment ' + index;
    const version = inspect(title, eventId, 'Loading the original assignment…');
    try {
      const view = sessions.get(sessionId);
      const original = live ? await view.chat.event(eventId)
        : view?.events.find(event => event.event_id === eventId);
      if (version !== inspectorVersion || !$('inspector').open) return;
      const record = original?.payload.RelatedSessionMessageRecorded;
      if (record?.direction !== 'sent' || !['instruction', 'question'].includes(record.message.kind)) {
        throw new Error('The original assignment is unavailable.');
      }
      $('inspector-title').textContent = (record.message.kind === 'question' ? 'Question ' : 'Instruction ') + index;
      const raw = element('details', null, 'text-limit');
      raw.append(element('summary', 'Recorded event'), element('pre', pretty(original)));
      $('inspector-body').replaceChildren(messageText(record.message.text, '', 'message-body'), raw);
    } catch (error) {
      if (version === inspectorVersion && $('inspector').open) inspect(title, eventId, error.message);
    }
  }

  function reportAssignments(block) {
    const links = element('div', null, 'report-assignments');
    links.append(element('span', 'Assignments'));
    for (const [index, {event, requestEventId}] of block.deliveries.entries()) {
      const link = button(String(index + 1), () => inspectAssignment(event.session_id, requestEventId, index + 1), 'text-button');
      link.setAttribute('aria-label', 'Open assignment ' + (index + 1));
      links.append(link);
    }
    return links;
  }

  function renderBlock(block, query, prior, searchEvent) {
    const {event} = block;
    if (block.type === 'activity') return renderActivity(block, query, toolClient, exactEvent, prior, searchEvent);
    if (block.type === 'reasoning') return reasoningDetails(event, block.text, query, true, block.summary, exactEvent);
    if (block.type === 'turn') {
      const node = element('div', null, 'turn');
      node.dataset.turn = block.turn;
      const label = turnLabels[block.source];
      if (label) node.append(element('p', label, 'turn-label'));
      return node;
    }
    if (block.type === 'finish') {
      if (block.status === 'completed') return document.createDocumentFragment();
      const label = event.payload.TurnFinished.finish_reason === 'provider_authentication' ? 'Agent stopped' : {awaiting_approval:'Waiting for approval',
        awaiting_input:'Waiting for input', failed:'Turn failed', cancelled:'Turn cancelled'}[block.status] || block.status;
      const node = element('p', null, 'finish');
      node.append(document.createTextNode(`${label} · `), time(event));
      return node;
    }
    if (block.type === 'child') {
      const child = sessions.get(block.session);
      const node = element('div', null, 'child-link');
      const actor = event.attributes?.['belltower.spawn.actor'];
      node.append(element('span', actor?.participant ? `${display(actor.participant)} added` : '↳'));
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
      node.append(element('span', block.text), time(event), eventEvidence(event, 'Call outcome'));
      if (live && !textOnly) {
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
      const detail = eventEvidence(event, block.text);
      detail.replaceChildren();
      highlight(detail, block.text, query);
      if (block.author) tint(detail, 'person:' + block.author);
      node.append(detail, time(event));
      if (block.resolution) node.append(eventEvidence(block.resolution, 'Delivery'));
      return node;
    }
    if (block.type === 'handoff') {
      const sender = sessions.get(block.session);
      const node = tint(element('article', null, 'message review'), 'agent:' + block.session);
      const meta = element('header', null, 'message-meta');
      meta.append(sender
        ? button(sender === root ? 'Agent' : sender.name, () => select(block.session, block.turn), 'review-link')
        : element('strong', 'Agent'), time(event));
      node.append(meta);
      const shown = block.deliveries?.find(delivery => delivery.event.event_id === searchEvent)?.event ?? event;
      const text = shown.payload.RelatedSessionMessageRecorded.message.text;
      if (shown.deferred) {
        const label = block.report ? 'Read full report' : 'Read full message';
        hydrateDisclosure(node, messageText(text, query, 'message-body'), shown, label, exactEvent, original =>
          messageText(original.payload.RelatedSessionMessageRecorded.message.text, query, 'message-body'));
      } else {
        node.append(block.report ? prose(text, query, reportExcerpt(text), 'Read full report') : prose(text, query));
        if (!block.deliveries) node.append(eventEvidence(event, block.report ? 'Report evidence' : 'Message evidence'));
      }
      if (block.deliveries) {
        const deliveryEvidence = element('details', null, 'text-limit');
        deliveryEvidence.append(element('summary', 'Report evidence'));
        for (const [index, delivery] of block.deliveries.entries()) {
          deliveryEvidence.append(eventEvidence(delivery.event, 'Delivery ' + (index + 1)));
        }
        node.append(reportAssignments(block), deliveryEvidence);
      }
      return node;
    }
    return messageRow(block, query, chatMentions());
  }

  function messageRow(block, query, mentions, readExact = exactEvent) {
    const event = block.event, user = block.role === 'User';
    const author = block.author || (user ? 'Participant' : (selected === root ? 'Agent' : selected.name));
    const own = block.local || block.author === (live ? state.name : firstSpeaker);
    const {node,meta,body} = messageShell(user,own,user ? memberLabel(author) : author,
      user ? author : selected.session.session_id,query,event.occurred_at);
    if (block.queued) {
      meta.append(element('span', block.queued, 'queue-status'));
      const view = selected;
      const retry = queueRetryButton(block, {live, mode}, view, message => {
        if (view !== selected) return;
        const limit = limitNotice(root?.usage, view.session.session_id);
        setStatus(limit ? limit + '. Edit limits to send the queued message.' : message);
      });
      if (retry) meta.append(retry);
    }
    if (block.model) meta.append(element('span', block.model, 'reply-model'));
    const people = user ? mentions : undefined;
    if (event.deferred) {
      hydrateDisclosure(body, messageText(block.text, query, 'message-body', people), event, 'Read full message', readExact, original => {
        const message = conversation([original]).find(item => item.type === 'message');
        const full = messageText(message?.text || '', query, 'message-body', people);
        imagePreviews(full, message?.images, event.session_id, toolClient);
        return full;
      });
    } else {
      body.append(live ? messageText(block.text, query, 'message-body', people) : prose(block.text, query, block.text, 'Read full message', people));
      imagePreviews(body, block.images, event.session_id, toolClient);
    }
    if (user && live && mentionParts(block.text,mentions).some(part => part.target?.subject === state.name)) {
      node.classList.add('mentioned-you');
    }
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
    const focus = selected?.searchFocus;
    const history = selected?.searchContext || selected;
    let recorded = history?.blocks || [];
    if (focus?.original) {
      const hit = history.events.find(e => e.event_id === focus.id);
      const source = hit?.attributes?.['belltower.report'];
      recorded = chatBlocks(history, mergeChatEvents(history.events, [focus.original]), {[focus.id]:source});
    }
    const messages = live ? [] : (selected && selected === root ? state.replies : (localChat()?.messages || []));
    const local = messages.map(message => ({...message, local:true, role:'User', event:message}));
    const disclosure = new Map();
    if (live && thread.dataset.session === selected?.session.session_id) {
      for (const block of thread.children) {
        if (!block.dataset.record) continue;
        const capture = node => ({open:node.open, nested:[...node.querySelectorAll('details')].map(item => item.open)});
        const activity = block.querySelector('.activity-body');
        const state = activity
          ? {open:block.open, steps:new Map([...activity.children].map(row => [row.dataset.step,capture(row)]))}
          : capture(block);
        disclosure.set(block.dataset.record, state);
        for (const id of block.dataset.eventIds?.split(' ') || []) disclosure.set('event:' + id, state);
      }
    }
    thread.dataset.session = selected?.session.session_id || '';
    const matches = [];
    const recovery = live && selected && !textOnly && !selected.searchContext && !selected.activeTurn && !selected.queueHead
      && recoveryEvent(selected.events, selected.branch);
    function entry(block, index) {
      const id = block.event.event_id;
      const ids = block.type === 'activity' ? block.items.flatMap(item =>
        [item.event.event_id, item.result?.event_id, item.policyApproval?.event_id].filter(Boolean))
        : block.deliveries?.map(delivery => delivery.event.event_id) ?? [id];
      const record = block.local ? 'local:' + index : block.type === 'reasoning' ?
        reasoningKey(block.event, block.ordinal, block.summary) : block.type + ':' + id;
      const activeHit = Boolean(focus && ids.includes(focus.id));
      const match = live ? activeHit : query && searchable(block, query);
      const prior = disclosure.get(record) || ids.map(event => disclosure.get('event:' + event)).find(Boolean);
      const node = renderBlock(block, match && (!live || chatSearch.current === focus.id) ? query : '',
        prior, activeHit ? focus.id : undefined);
      if (!node.dataset) return node;
      if (id && id === recovery) {
        const actions = element('span', null, 'recovery-actions');
        if (block.event.payload.TurnFinished?.finish_reason === 'provider_authentication') {
          if (manageKeys) actions.append(button('Manage API keys', manageKeys, 'control'));
        } else actions.append(button('Continue', () => {
          if (selected.activeTurn || selected.queueHead || selected.reply.sending) return;
          // Do not send an existing draft, attachment or uncertain prior post.
          if (!input.value && !selected.reply.attachment && !selected.reply.pendingPost) {
            input.value = 'Continue from the last saved result. Check completed work before repeating any steps.';
            editReply();
            $('composer').requestSubmit();
          }
          input.focus();
        }, 'text-button'));
        actions.append(button('Choose provider', () => $('change-model').click(), 'text-button'));
        node.append(actions);
      }
      node.dataset.record = record;
      if (id) {
        node.dataset.event = id;
        node.dataset.eventIds = ids.join(' ');
      }
      if (match) {
        node.dataset.match = '';
        if (live && block.type !== 'activity') node.classList.add('current-match');
        matches.push(node);
      }
      if (prior && block.type !== 'activity') {
        if (node.localName === 'details' && !match) node.open = prior.open;
        [...node.querySelectorAll('details')].forEach((item, i) => { item.open = Boolean(prior.nested?.[i]); });
      }
      return node;
    }
    thread.replaceChildren(...recorded.map(entry));
    if (live && history?.older != null)
      thread.prepend(button(history.historyError ? 'Retry earlier messages' : 'Earlier messages', () => olderMessages(selected), 'text-button'));
    if (selected?.searchContext) thread.prepend(element('p', 'Earlier conversation', 'turn-label'));
    if (selected && selected === root && local.length) thread.append(element('p', 'Local messages', 'turn-label'));
    thread.append(...local.map(entry));
    renderPartial(disclosure);
    if (!recorded.length && !local.length && !selected?.partial) {
      const error = live && selected?.recentError;
      const loading = live && selected && selected.cursor == null && !error;
      thread.append(element('p', error || (loading ? 'Loading recent messages…' :
        live && !root ? 'Open a chat or start one.' : 'No messages yet.'), 'empty'));
      if (error) thread.append(button('Retry loading chat', () => {
        selected.recentError = null;
        renderThread();
        void watchTask();
      }, 'text-button'));
    }
    if (live) renderLiveActions();
    else showMatch(matches, Boolean(query && !matchRecord));
    updateLatest();
  }

  function updatePartialText(container, value, omittedAfter) {
    const prefix = omittedAfter == null ? value : value.slice(0, omittedAfter);
    const text = container.firstChild;
    if (text.length < prefix.length) text.appendData(prefix.slice(text.length));
    if (omittedAfter == null) return;
    if (container.childNodes.length === 1) container.append(
      element('span', '\n… Live snapshot truncated …\n', 'stream-gap'), document.createTextNode(''));
    const suffix = value.slice(omittedAfter);
    const newer = container.lastChild;
    if (newer.length < suffix.length) newer.appendData(suffix.slice(newer.length));
  }

  function renderPartial(disclosure) {
    const partial = selected?.searchContext ? null : selected?.partial;
    let reply = thread.querySelector('[data-streaming]');
    if (!partial) {
      thread.querySelectorAll('[data-stream-reasoning]').forEach(node => node.remove());
      reply?.remove();
      return;
    }
    thread.querySelector('.empty')?.remove();
    const call = partial.event.turn_id + '/' + partial.ordinal;
    if (reply && reply.dataset.streaming !== call) { reply.remove(); reply = null; }
    for (const kind of ['reasoning', 'summary']) {
      let reasoning = thread.querySelector('[data-stream-reasoning="' + kind + '"]');
      const key = reasoningKey(partial.event, partial.ordinal, kind === 'summary');
      if (reasoning && reasoning.dataset.record !== key) { reasoning.remove(); reasoning = null; }
      if (!partial[kind]) { reasoning?.remove(); continue; }
      if (!reasoning) {
        reasoning = reasoningDetails(partial.event, '', '', false, kind === 'summary');
        reasoning.dataset.streamReasoning = kind;
        reasoning.dataset.record = key;
        reasoning.open = disclosure?.get(reasoning.dataset.record)?.open || false;
        thread.insertBefore(reasoning, reply);
      }
      updatePartialText(reasoning.querySelector('pre'), partial[kind], partial.omittedAfter?.[kind]);
    }
    if (partial.text) {
      if (!reply) {
        reply = renderBlock({...partial, text:''}, '');
        reply.dataset.streaming = call;
        thread.append(reply);
      }
      const body = reply.querySelector('.message-body');
      const gap = partial.omittedAfter?.text;
      if (gap == null) renderStreamingProse(body, partial.text);
      else {
        // A reconnect snapshot can omit the middle of a long reply. A Markdown
        // fence or formula must never span those missing bytes.
        if (!body.querySelector('.stream-gap')) body.replaceChildren(element('div'),
          element('span', '… Live snapshot truncated …', 'stream-gap'), element('div'));
        renderStreamingProse(body.firstChild, partial.text.slice(0, gap));
        renderStreamingProse(body.lastChild, partial.text.slice(gap));
      }
    }
  }

  function renderSession() {
    drawUsage();
    const record = selected?.session;
    const readOnly = Boolean(!live && selected && selected !== root);
    $('composer').hidden = Boolean(live && !selected);
    $('composer').classList.toggle('read-only', readOnly);
    for (const control of [input, $('send-message'), $('compose-status')]) control.hidden = readOnly;
    drawModel();
    if (live) drawActivity();
    const parent = record?.parent_session_id;
    $('back').hidden = !parent;
    $('back').onclick = parent ? () => select(parent, record.parent_turn_id) : null;
    renderSessionButtons();
    if (live) {
      $('add-agent').hidden = textOnly || peopleOnly() || chatOnly() || !selected?.branch;
      updateComposer();
    }
    renderPeople();
    renderThread();
  }

  function renderSessionButtons() {
    const available = Boolean(selected && browsingContext === 'chat');
    $('usage-subagents').hidden = !available;
    $('browser-home').querySelector('[data-page=graph]').hidden = !available;
    $('graph-panel').hidden = !available || browser.page()?.kind !== 'graph';
    const approvals = new Set(childRequests.map(request => request.session_id));
    navigation.update(null,
      root?.session.session_id, selected?.session.session_id, Array.from(sessions.values(), view => ({
        id:view.session.session_id, parent:view.session.parent_session_id, name:view === root ? 'Main chat' : view.name,
        status:approvals.has(view.session.session_id) ? 'Needs approval' : (view.agentStatus || 'Idle'), objective:view.session.objective,
      })));
  }
  $('usage-subagents').onclick = () => {
    browser.openGraph();
    toggleDetails(true);
    $('agent-tree').querySelector('[aria-current="true"]')?.focus({preventScroll:true});
  };
  const chooseDraftModel = bindModelPicker({live, hosted, sessions, currentView:() => selected, mainSession:() => root, select, drawModel,
    refreshProviders:hosted?.account.can_manage_provider_keys ? () => loadConnections(true) : null,
    manageKeys});
  document.addEventListener('pointerdown',event => {
    if (!$('task-people').contains(event.target)) $('task-people').open = false;
  });
  browser.reset();
  setDate();
  renderSessionButtons();
  $('search').addEventListener('input', () => {
    if (!live) { matchRecord = null; renderThread(); return; }
    const query = $('search').value.trim();
    chatSearch.start(selected, query);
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
    showRecordedFolder();
    $('export-session').onclick = () => { chatMenu.close(); $('archive').click(); };
    updateComposer();
  }
  if (live) {
    const refreshFiles = () => {
      if (document.hidden || $('details').hidden || browser.page()?.kind === 'graph') return;
      if (activePreview?.live) void refreshPreview(activePreview);
      else if (trays.detailsOpen) void loadFiles();
    };
    setInterval(refreshFiles,5000);
    setInterval(refreshChildRequests,3000);
    document.addEventListener('visibilitychange',refreshFiles);
    // A single task read also sees descendants without a subscribed chat stream.
    const refreshVisibleUsage = () => {
      if (document.hidden || $('workspace').hidden || !$('settings-page').hidden) return;
      refreshUsage();
      if (root?.workspaceReady && sessions.size > 1 &&
        ((!$('details').hidden && !$('graph-panel').hidden) || [...sessions.values()].some(view => view !== root && view.agentStatus === 'Working')))
        void refreshWorkflow(root);
    };
    setInterval(refreshVisibleUsage,3000);
    document.addEventListener('visibilitychange',refreshVisibleUsage);
    window.addEventListener('focus',refreshVisibleUsage);
    $('chats-title').textContent = hosted || personal ? 'Chats' : 'Shared chats';
    const warmCatalog = () => {
      const connection = selected?.session.connection_id || (personal ? personal.connection?.id : live.connections[0]?.id);
      if (!textOnly && !directContact && connection && !document.hidden) Promise.resolve(live.catalog(connection)).catch(() => {});
    };
    warmCatalog();
    setInterval(warmCatalog, 300_000);
    $('mention-agent').hidden = Boolean(personal);
    if (!personal) refreshMentionMenu = bindMentions(input, $('mention-agent'), $('mention-options'), chatMentions, editReply, canMentionAgent);
    composerCommands(input,$('attach-image'),[
      {name:'attach',label:'Attach image',control:$('image-file'),add:true},
      {name:'mention',label:'Mention someone',control:$('mention-agent')},
      {name:'model',label:'Change model',control:$('change-model')},
      {name:'agent',label:'New subagent',control:$('add-agent'),add:true},
      {name:'graph',label:'Open agent graph',control:$('usage-subagents'),add:true},
      {name:'limits',label:'Edit limits',control:$('edit-budget'),add:true},
      {name:'usage',label:'Show usage',control:$('session-usage')},
      {name:'settings',label:'Open settings',control:$('settings')},
    ]);
    if (hosted) {
      const refresh = () => {
        if (!document.hidden) void refreshDirectory().catch(() => {}); // Keep the cached roster while offline.
      };
      input.addEventListener('focus', refresh);
      $('task-people').addEventListener('toggle', () => {
        if (!$('task-people').open) return;
        if (root) void loadAudience(root);
        refresh();
      });
      document.addEventListener('visibilitychange', refresh);
      setInterval(refresh, 10000);
    }
    $('close-setup').onclick = () => $('setup-dialog').close();
    $('add-agent').onclick = async () => {
      if (!selected?.branch) return;
      try { await loadConnections(); openSetup(true); }
      catch (error) { setStatus(error.message); }
    };

    const exportButton = $('export-session');
    const exportStatus = $('export-status');
    let dismissExport;
    exportButton.onclick = async () => {
      const id = menuId || root?.session.session_id;
      if (textOnly || !id || exportButton.disabled) return;
      if (chatMenu.visible()) chatMenu.close();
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
          exportStatus.replaceChildren('Trace download started', element('code', link.download));
        } finally {
          link.remove();
          setTimeout(() => URL.revokeObjectURL(link.href), 60000);
        }
      } catch (error) {
        exportStatus.textContent = 'Export failed · ' + error.message;
      } finally {
        exportButton.disabled = false;
        if (!exportStatus.textContent.startsWith('Export failed')) dismissExport = setTimeout(() => { exportStatus.textContent = ''; }, 12000);
      }
    };
    $('copy-chat-link').onclick = async () => {
      const link = new URL(hosted?.public_route || workspacePath, location.origin);
      link.searchParams.set('task', menuId);
      if (hosted) link.searchParams.set('space',hosted.space);
      try {
        await navigator.clipboard.writeText(link.href);
        chatMenu.close(); setStatus('Chat link copied. Existing participants can open it.');
      } catch {
        const field = element('input'); field.readOnly = true; field.value = link.href;
        field.setAttribute('aria-label','Chat link for existing participants');
        $('chat-menu-status').replaceChildren(field); field.select();
      }
    };
    const requested = new URL(location.href).searchParams.get('task');
    // Restoring Settings over a draft must not select the newest existing chat.
    const first = location.hash !== '#new-chat' && !location.hash.startsWith('#dm/') &&
      (requested || (!location.hash && [...tasks.values()].find(s => !s.empty && !s.account_task)?.session_id));
    if (draft && !first && !location.hash) history.replaceState(null,'',location.pathname+location.search+'#new-chat');
    notices.update(live.listing, visiblePosition());
    if (first && (!requested || location.hash)) void openLiveTask(first);
    // The sidebar and unread indicators share one poll for the whole workspace.
    let refreshing;
    syncChatNames = () => refreshing ??= discoverChats().finally(() => { refreshing = null; });
    async function discoverChats() {
      const startVersion = switchingTask;
      try {
        const listing = await live.listChats(), sessions = listing.sessions;
        if (startVersion !== switchingTask) return;
        const previous = [...tasks.values()];
        const changed = previous.length !== sessions.length || sessions.some((task, index) =>
          previous[index]?.session_id !== task.session_id || previous[index]?.display_name !== task.display_name ||
          Boolean(previous[index]?.empty) !== Boolean(task.empty) || previous[index]?.directoryOnly !== task.directoryOnly ||
          previous[index]?.human_count !== task.human_count || previous[index]?.people_only !== task.people_only ||
          previous[index]?.guest_files !== task.guest_files || previous[index]?.guest_agent !== task.guest_agent ||
          chatSummary(previous[index]).updated !== chatSummary(task).updated || previous[index].project_root !== task.project_root);
        if (changed) {
          for (const task of sessions) task.agent_count = tasks.get(task.session_id)?.agent_count;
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
          if (textOnly) {
            if (current && previous.find(task => task.session_id === activeChat)?.guest_files !== current.guest_files) {
              files.resetListing();
              resetBrowserFolder();
            } else browserHome();
          }
          renderChats(); renderHeader();
        }
        updateDirectory?.(listing);
        notices.update(listing, visiblePosition());
      } catch (error) {
        if (hosted && error.status === 404) location.replace(workspacePath);
        // Transient failures retain the last list until the next refresh.
      }
    }
    // A chat created on another device can be newer than a background
    // page's list. Join its normal poll instead of reconnecting the host.
    if (hosted) window.refreshHostChats = syncChatNames;
    if (!location.hash.startsWith('#dm/')) void (personal ? personal.refresh() : loadConnections().then(() => warmCatalog()))
      .catch(error => { if (personal) $('draft-status').textContent = error.message; else setStatus(error.message); });
    setInterval(syncChatNames, 5000);
    document.addEventListener('visibilitychange', syncChatNames);
  }
  $('app').hidden = false;
  $('loading').hidden = true;
  pageRoute();
  const manage = () => openSettings('workspaces',$('my-profile'));
  if (personal) {
    const bridge = window.webkit?.messageHandlers?.personal;
    const send = body => bridge?.postMessage(body).catch(error => { $('draft-status').textContent = error.message; });
    window.refreshPrivateChat = async () => {
      try {
        await Promise.all([syncChatNames(),personal.refresh({preferences:true})]);
      } catch (error) { setStatus(error.message); }
    };
    const showDirectory = window.mountDesktopDirectory(send,false);
    window.renderConversationDirectory = (entries,key,hosts,signedOut,subject) => {
      desktopAccount = signedOut ? '' : subject || '';
      if (desktopAccount !== mode.desktopAccount) {
        mode.desktopAccount = desktopAccount;
        personal.accountChanged();
        accountChanged();
      }
      refreshProfile();
      showDirectory(entries,key,hosts,signedOut);
    };
    window.renderConversationDirectory([{key:'private',name:'This Mac',device:true}],'private',[],true);
    send({action:'ready'});
  } else if (hosted) updateDirectory = hostChatDirectory(hosted,live.listing,manage);
  else {
    const current = preview?.current || {id:'live',name:'Local'};
    const entries = (preview?.available() || [current]).map(space => {
      const key = 'belltower.workspace.v1.'+space.id;
      let saved = {};
      try { saved = JSON.parse(localStorage.getItem(key)) || {}; } catch {}
      const catalog = (saved.chats || []).map(chat => ({id:chat.id,kind:'chat',title:saved.chatLabels?.[chat.id] || chat.title,
        updated:timestamp(chat.messages?.at(-1)?.occurred_at || chat.created).getTime() || 0}));
      if (space.id === mode.root) {
        const record = mode.sessions.find(view => view.session.session_id === mode.root)?.session;
        catalog.push({id:mode.root,kind:'chat',title:saved.chatLabels?.[mode.root] || record?.display_name || 'Chat',updated:timestamp(saved.replies?.at(-1)?.occurred_at || record?.updated_at).getTime() || 0});
      }
      if (preview) {
        const activity = recordedDirectActivity(key+'.direct'), own = saved.name || 'You';
        const members = space.members || Object.keys(rootNames);
        for (const id of new Set([...members,...activity.keys(),own])) {
          const name = space.id === mode.root ? rootNames[id] || id : id;
          catalog.push({id,kind:'dm',self:id === own,title:id === own ? 'Saved messages' : name,updated:activity.get(id) || 0});
        }
      }
      return {key:space.id,name:space.name,catalog,device:true};
    });
    window.mountChatDirectory({open(key,kind,id) {
      const url = new URL(location.pathname,location.origin);
      if (preview && key !== mode.root) url.searchParams.set('space',key);
      if (kind === 'chat') url.searchParams.set('task',id);
      if (kind === 'dm') url.hash = 'dm/'+encodeURIComponent(id);
      location.assign(url);
    },manage,create:workspaceActions?.create})(entries,current.id);
  }
}

export function openWorkspace() {
  start().catch(error => {
    const loading = $('loading'), exit = loading.querySelector('a');
    loading.replaceChildren(element('span', error.message), ' ', button('Retry', () => location.reload()));
    if (exit) loading.append(' ',exit);
  });
}

// The router starts the chat explicitly once its host transport is ready.
if (location.pathname === '/' || location.pathname === workspacePath) openWorkspace();
