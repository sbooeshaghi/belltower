import {formatFileChange,formatOutput} from './tool-format.mjs';
// Presentation only. The native reader owns archive validation and source parsing.
export function timestamp(value) {
  if (typeof value !== 'string' || !/T.*(?:Z|[+-]\d{2}:\d{2})$/.test(value)) return null;
  const time = Date.parse(value);
  return Number.isFinite(time) ? time : null;
}
export function category(kind) {
  if (['user', 'assistant', 'system'].includes(kind)) return 'message';
  if (['tool_call', 'tool_result'].includes(kind)) return 'tool';
  return kind === 'reasoning' ? 'reasoning' : 'other';
}
export function elapsed(ms) {
  if (ms === null) return 'No time';
  if (Math.abs(ms) < 60000) return `${(ms / 1000).toFixed(1)}s`;
  const seconds = Math.floor(Math.abs(ms) / 1000);
  return `${ms < 0 ? '−' : ''}${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}
export function model(document, tools) {
  const members = new Map(document.task.members.map(m => [m.session_id, m]));
  const sessionsById = new Map(document.sessions.map(s => [s.session_id, s]));
  const sessions = [];
  function visit(id, depth) {
    const source = sessionsById.get(id), member = members.get(id);
    const name = member.identity.task_name?.split('/').filter(Boolean).at(-1);
    const label = id === document.task.root ? 'Main session' : name || `Child ${sessions.length}`;
    const session = {...source, member, depth, label};
    sessions.push(session);
    const firstTime = member => sessionsById.get(member.session_id).events.reduce((first, event) => event.origin === 'inherited_context' ? first : Math.min(first, timestamp(event.entry.timestamp) ?? Infinity), Infinity);
    const children = document.task.members.filter(m => m.parent === id).sort((a,b) => firstTime(a) - firstTime(b) || a.session_id.localeCompare(b.session_id));
    for (const child of children) visit(child.session_id, depth + 1);
  }
  visit(document.task.root, 0);
  const events = sessions.flatMap((session, si) => session.events.map((event, ei) => ({
    ...event, key: `${session.session_id}/${event.entry.id}`, session,
    time: timestamp(event.entry.timestamp), order: [si, ei]
  })));
  const times = events.filter(e => e.time !== null && e.origin !== 'inherited_context').map(e => e.time);
  const start = times.length ? times.reduce((a,b) => Math.min(a,b)) : null;
  const end = times.length ? times.reduce((a,b) => Math.max(a,b)) : null;
  events.sort((a,b) => (a.time ?? Infinity) - (b.time ?? Infinity) || a.order[0] - b.order[0] || a.order[1] - b.order[1]);
  const pairs = toolPairs(events, tools);
  // The verified capture summary predates request UUIDs. Display the same
  // unmatched count as the activity rows without changing the archived document.
  for (const session of sessions) {
    if (session.harness === 'belltower') {
      const pending = session.events.filter(e => e.entry.kind === 'tool_call' && !pairs.has(`${session.session_id}/${e.entry.id}`));
      session.health = {...session.health, pending_tools:pending.length};
    }
  }
  const view = {sessions, events, pairs, start, end, duration: start === null ? null : end - start};
  // Names describe already-verified children; they never establish parentage.
  for (const {call,child} of childLinks(view,pairs)) {
    if (child.member.identity.task_name?.split('/').filter(Boolean).length) continue;
    let input;
    try { input = JSON.parse(call.entry.text); } catch { continue; }
    const name = [input?.name,input?.description,input?.task_name]
      .find(value => typeof value === 'string' && value.trim());
    if (name) child.label = name.trim();
  }
  return view;
}
export function filterEvents(events, {session = '', kind = 'activity', search = '', inherited = false} = {}) {
  const query = search.trim().toLowerCase();
  return events.filter(e => {
    const k = e.entry.kind;
    const activity = ['user','assistant','tool_call','tool_result','reasoning','status','attachment','incomplete','malformed','error'].includes(k) || !!formatFileChange(e.entry,e.session.harness);
    return (!session || e.session.session_id === session)
      && (inherited || e.origin !== 'inherited_context')
      && (!query || `${e.entry.title} ${e.entry.text} ${e.entry.call_id || ''} ${e.session.label}`.toLowerCase().includes(query))
      && (kind === 'all' || (kind === 'activity' && activity)
        || (kind === 'messages' && category(k) === 'message')
        || (kind === 'tools' && category(k) === 'tool')
        || (kind === 'incomplete' && ['incomplete','malformed'].includes(k)) || kind === k);
  });
}
export function position(event, start, end) {
  if (event.time === null || start === null) return null;
  return end === start ? 50 : Math.max(0, Math.min(100, (event.time - start) / (end - start) * 100));
}
export function buckets(events, start, end, count = 180) {
  const groups = new Map();
  for (const event of events) {
    const x = position(event, start, end);
    if (x === null) continue;
    const bin = Math.round(x * count / 100);
    if (!groups.has(bin)) groups.set(bin, []);
    groups.get(bin).push(event);
  }
  return [...groups.values()];
}

export function reportGroupKey(event) {
  const proof = event.report;
  if (event.entry.title !== 'Received · Result' || !event.peer || !proof?.message_id
    || !proof.request_event_id || !proof.branch_id || !proof.source_branch_id || !proof.turn_id) return null;
  return JSON.stringify([event.session.session_id, proof.branch_id, event.peer.session_id,
    proof.source_branch_id, proof.turn_id, proof.message_id]);
}

export function reportAssignment(events, delivery) {
  return events.find(event => event.session.session_id === delivery.session.session_id
    && event.entry.id === delivery.report.request_event_id && event.origin !== 'inherited_context'
    && ['Sent · Instruction', 'Sent · Question'].includes(event.entry.title));
}

// Chat is a presentation of activity in source order, never a replacement log.
export function conversation(events) {
  const ordered = [...events].sort((a,b) => a.order[0] - b.order[0] || a.order[1] - b.order[1]);
  const blocks = [];
  const reports = new Map();
  for (const event of ordered) {
    const key = reportGroupKey(event);
    const report = reports.get(key);
    if (report) {
      report.events.push(event);
      continue;
    }
    const type = event.peer || ['user','assistant'].includes(event.entry.kind) ? 'message' : 'activity';
    const last = blocks.at(-1);
    if (type === 'activity' && last?.type === type && last.events[0].session.session_id === event.session.session_id
        && last.events[0].origin === event.origin) last.events.push(event);
    else {
      const block = {type,events:[event]};
      blocks.push(block);
      if (key) reports.set(key, block);
    }
  }
  return blocks;
}
// Native links survive reused provider IDs. Older records and external logs
// require a unique forward match in the available scope.
export function toolPairs(events, tools) {
  const groups = new Map(), pairs = new Map();
  for (const event of events) {
    const {session,origin,entry} = event;
    if (!entry.call_id || !['tool_call','tool_result'].includes(entry.kind)) continue;
    const native = session.harness === 'belltower';
    const label = native && tools?.[session.session_id]?.[entry.id];
    if (native && !label) continue;
    const key = JSON.stringify([session.session_id,origin,entry.call_id,label?.branch,native && entry.title]);
    if (!groups.has(key)) groups.set(key,[]);
    groups.get(key).push({event,request:label?.request});
  }
  for (const group of groups.values()) {
    const calls = group.filter(row => row.event.entry.kind === 'tool_call');
    const results = group.filter(row => row.event.entry.kind === 'tool_result');
    const byRequest = new Map();
    for (const {event,request} of results) {
      if (request == null && (calls.length !== 1 || results.length !== 1)) continue;
      const key = request == null ? calls[0].event.key : `${event.session.session_id}/${request}`;
      byRequest.set(key,byRequest.has(key) ? null : event);
    }
    for (const {event:call} of calls) {
      const result = byRequest.get(call.key);
      if (result && call.order[1] < result.order[1]) {
        pairs.set(call.key,result);
        pairs.set(result.key,call);
      }
    }
  }
  return pairs;
}

// A result is nested only when its call is in the same visible activity block.
export function activityRows(block, pairs) {
  const keys = new Set(block.events.map(e => e.key));
  return block.events.filter(e => e.entry.kind !== 'tool_result' || !keys.has(pairs.get(e.key)?.key))
    .map(event => ({event,result:event.entry.kind === 'tool_call' && keys.has(pairs.get(event.key)?.key) ? pairs.get(event.key) : null}));
}
export function chatLocation(blocks, event, pairs, pageSize = 40) {
  const block = blocks.findIndex(b => b.events.some(e => e.key === event.key));
  if (block < 0) return null;
  const rows = blocks[block].type === 'activity' ? activityRows(blocks[block],pairs) : [];
  const row = rows.findIndex(r => r.event.key === event.key || r.result?.key === event.key);
  return {block,page:Math.floor(block / pageSize),row,rowKey:rows[row]?.event.key || event.key};
}
export function activityIssues(events, pairs) {
  let failed = 0, unmatched = 0;
  const keys = new Set(events.map(e => e.key));
  for (const e of events) {
    if (e.entry.kind === 'tool_call') {
      const result = pairs.get(e.key);
      if (!result) unmatched++;
      else if (formatOutput(result.entry).tone === 'error') failed++;
    } else if (e.entry.kind === 'tool_result' && !keys.has(pairs.get(e.key)?.key)) {
      if (formatOutput(e.entry).tone === 'error') failed++;
    } else if (e.entry.kind === 'error' || formatFileChange(e.entry,e.session.harness)?.tone === 'error') failed++;
  }
  return {failed,unmatched};
}
// This is navigation over the verified hierarchy, not discovery of new children.
// Require a unique forward tool pair and an explicit result identity. Never use
// prompt text, timing, partial names, or inherited copies to establish a link.
export function childLinks(view, pairs) {
  const candidates = [];
  for (const call of view.events) {
    if (call.origin === 'inherited_context' || call.entry.kind !== 'tool_call') continue;
    const result = pairs.get(call.key);
    if (!result) continue;
    const name = call.entry.title.split('.').at(-1);
    let value;
    try { value = JSON.parse(result.entry.text); } catch { continue; }
    const children = view.sessions.filter(s => s.member.parent === call.session.session_id);
    let matches = [];
    if (call.session.harness === 'codex' && name === 'spawn_agent' && value && !Array.isArray(value)) {
      const hasId = typeof value.agent_id === 'string', hasName = typeof value.task_name === 'string';
      matches = children.filter(s => (hasId || hasName) && (!hasId || s.member.identity.id === value.agent_id)
        && (!hasName || s.member.identity.task_name === value.task_name));
    } else if (call.session.harness === 'claude' && ['Agent','Task'].includes(name) && Array.isArray(value)) {
      const ids = value.filter(x => x?.type === 'text' && typeof x.text === 'string')
        .map(x => /^agentId: ([a-zA-Z0-9_-]+)(?:[ \n]|$)/.exec(x.text)?.[1]).filter(Boolean);
      if (ids.length === 1) matches = children.filter(s => s.member.identity.id === `${call.session.member.identity.id}/agent/${ids[0]}`);
    }
    if (matches.length === 1) candidates.push({call,result,child:matches[0]});
  }
  return candidates.filter(link => candidates.filter(other => other.child.session_id === link.child.session_id).length === 1);
}
