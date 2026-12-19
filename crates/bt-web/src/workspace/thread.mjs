export function kind(event) {
  return Object.keys(event.payload)[0];
}

// Live and window replay both use the journal request. Older results may
// lack a link, so only settle an unambiguous open call on the same branch.
export function updateToolRequests(view, event) {
  const tag = kind(event);
  if (tag === 'ToolCallRequested') {
    view.tools.set(event.event_id, event);
    return;
  }
  if (!['ToolApprovalRequested','ToolApprovalResolved','ToolExecutionFinished'].includes(tag)
      || event.attributes?.['tool.not_started']) return;
  const data = event.payload[tag];
  let id = event.attributes?.['tool.request_event_id'];
  if (!id) {
    const matches = [...view.tools.values()].filter(tool =>
      tool.branch_id === event.branch_id && tool.payload.ToolCallRequested.call_id === data.call_id);
    if (matches.length > 1) return;
    id = matches[0]?.event_id ?? JSON.stringify([event.branch_id, data.call_id]);
  }
  if (tag === 'ToolApprovalRequested') view.approvals.set(id, event);
  else view.approvals.delete(id);
  if (tag === 'ToolExecutionFinished') {
    view.tools.delete(id);
    if (view.ask?.event_id === id) view.ask = null;
  }
}

export function timestamp(value) {
  if (!Array.isArray(value)) return new Date(value);
  const [year, day, hours, minutes, seconds, nanoseconds, tzHours, tzMinutes, tzSeconds] = value;
  return new Date(Date.UTC(year, 0, day, hours - tzHours, minutes - tzMinutes, seconds - tzSeconds, nanoseconds / 1e6));
}

function parts(message, select, summary = false) {
  return (message.parts || []).flatMap(part => {
    const value = select(part);
    return value?.text?.trim() && !value.redacted && Boolean(value.summary) === summary ? [value.text] : [];
  }).join('\n\n');
}

function messageContent(message) {
  const content = parts(message, part => part.Text || part.Refusal);
  const declined = message.role === 'Assistant' && message.parts?.some(part => part.Refusal);
  const text = declined && !content.trim() ? 'The model declined the request.' : content;
  const images = (message.parts || []).flatMap(part => part.Image ? [part.Image.image] : []);
  return {text, ...(images.length ? {images} : {})};
}

export function callModel(data, attributes) {
  const model = attributes?.['gen_ai.response.model'] || data.model;
  return model && [model, data.serving_provider].filter(Boolean).join(' · ');
}

// Mirrors bt-core's pre-turn ordinal and post-tool maintenance bit.
export function isContextMaintenance(ordinal) {
  return ordinal === 0 || (ordinal & 0x8000_0000) !== 0;
}

export function appendChunk(partial, event, model) {
  const {llm_call_ordinal:ordinal, deltas} = event.payload.CompletionChunk;
  if (isContextMaintenance(ordinal)) return partial;
  for (const delta of deltas) {
    const text = delta.AppendText?.text || delta.AppendRefusal?.text;
    const reasoning = delta.AppendReasoning;
    const thought = reasoning && !reasoning.redacted && reasoning.text;
    if (!text && !thought) continue;
    if (!partial || partial.event.turn_id !== event.turn_id || partial.ordinal !== ordinal) {
      partial = {event, ordinal, model, text:'', reasoning:'', summary:'', role:'Assistant', type:'message'};
    }
    if (text) partial.text += text;
    if (thought) partial[reasoning.summary ? 'summary' : 'reasoning'] += thought;
  }
  return partial;
}

export function conversation(events, display = id => id, reportSources, queueHead) {
  const blocks = [];
  const reports = new Map();
  const calls = new Map();
  const requests = new Map();
  const pending = new Map();
  const completions = new Map();
  const models = new Map();
  const finishedModels = new Map();
  for (const event of events) {
    const call = event.payload.CompletionFinished;
    if (call?.llm_call_ordinal != null && !isContextMaintenance(call.llm_call_ordinal) && call.model) {
      finishedModels.set(event.turn_id + '/' + call.llm_call_ordinal, callModel(call, event.attributes));
    }
  }
  const ordinals = new Map();
  const summaryFailures = new Map();
  let paused = false;
  let activity;
  let turn;

  function add(block) {
    activity = undefined;
    blocks.push(block);
  }
  function work(item) {
    if (!activity || activity.turn !== turn) {
      activity = {type:'activity', event:item.event, items:[], turn};
      blocks.push(activity);
    }
    activity.items.push(item);
  }

  for (const event of events) {
    const tag = kind(event);
    const data = event.payload[tag];
    const request = event.attributes?.['tool.request_event_id'];
    const wireKey = data.call_id == null ? null : JSON.stringify([event.branch_id, data.call_id]);
    const invocation = event.attributes?.['tool.not_started'] ? null
      : request ? requests.get(request) : calls.get(wireKey);
    const maintenance = isContextMaintenance(data.llm_call_ordinal);
    if (data.llm_call_ordinal != null && !maintenance) ordinals.set(event.turn_id, data.llm_call_ordinal);
    if (event.turn_id && data.model && !maintenance && ['CompletionRequested','CompletionFinished','TurnStarted'].includes(tag)) {
      models.set(event.turn_id, finishedModels.get(event.turn_id + '/' + data.llm_call_ordinal) || callModel(data));
    }
    if (tag === 'CompletionChunk' || tag === 'CompletionFinished') {
      const key = event.turn_id + '/' + data.llm_call_ordinal;
      const call = completions.get(key) || {tools:new Map(), stop:null};
      if (tag === 'CompletionChunk') {
        for (const delta of data.deltas) {
          if (delta.OpenToolCall) {
            const {call_id, tool_name, arguments:args} = delta.OpenToolCall;
            call.tools.set(call_id, {tool_name, arguments:args, fragments:''});
          }
          const fragment = delta.AppendToolCallArguments;
          const tool = fragment && call.tools.get(fragment.call_id);
          if (tool) tool.fragments += fragment.partial_json;
          if (delta.Finished) call.stop = delta.Finished.provider_reason;
        }
        completions.set(key, call);
      } else {
        if (/^error(?:$|:)/i.test(data.finish_reason)) {
          const proposals = Array.from(call.tools.values(), tool => {
            let args = tool.arguments;
            if (tool.fragments) {
              try { args = JSON.parse(tool.fragments); } catch { /* Partial input remains in the evidence. */ }
            }
            return toolLabel({tool_name:tool.tool_name, arguments:args});
          });
          const details = [call.stop && `provider stopped with ${call.stop}`,
            proposals.length && `proposed ${proposals.join(', ')}`].filter(Boolean);
          const description = maintenance ? 'Context summary failed' : `Model call ${data.llm_call_ordinal} failed`;
          const block = {type:'failure', event, text:description + (details.length ? ' · ' + details.join(' · ') : '')};
          add(block);
          if (maintenance) summaryFailures.set(event.turn_id, block);
        }
        completions.delete(key);
      }
    } else if (tag === 'TurnStarted') {
      paused = false;
      turn = data.turn_id;
      add({type:'turn', event, turn, source:data.source});
    } else if (tag === 'MessageAppended') {
      const message = data.message;
      if (message.role !== 'User' && message.role !== 'Assistant') continue;
      for (const summary of [false, true]) {
        const text = parts(message, part => part.Reasoning, summary);
        if (text) add({type:'reasoning', event, text, summary, ordinal:ordinals.get(event.turn_id)});
      }
      const content = messageContent(message);
      if (content.text || content.images) add({type:'message', event, ...content, role:message.role, author:message.participant, model:message.role === 'Assistant' ? models.get(event.turn_id) : null});
    } else if (tag === 'ToolCallRequested') {
      const call = {type:'tool', event, data};
      requests.set(event.event_id, call);
      calls.set(wireKey, calls.has(wireKey) ? null : call);
      work(call);
    } else if (tag === 'ToolExecutionFinished') {
      const call = invocation;
      if (call && !call.result) {
        call.result = event;
      } else {
        work({type:'result', event, data});
      }
      if (call && calls.get(wireKey) === call) calls.delete(wireKey);
    } else if (tag === 'ToolApprovalResolved' && data.decision.Approved?.source?.kind === 'policy' && invocation) {
      invocation.policyApproval = event;
    } else if (tag === 'ToolApprovalRequested' || tag === 'ToolApprovalResolved') {
      const decision = data.decision?.Approved || data.decision?.Denied;
      const actor = decision?.source?.kind === 'human' && decision.decided_by ? ` by ${display(decision.decided_by)}` : '';
      add({type:'notice', event, text:tag === 'ToolApprovalRequested'
        ? `Approval requested for ${data.tool_name}`
        : `Tool ${data.decision.Approved ? 'approved' : 'denied'}${actor} · ${data.tool_name}`});
    } else if (tag === 'SessionSpawned') {
      add({type:'child', event, session:data.child_session_id, text:data.objective});
    } else if (tag === 'SessionQueuedMessageEnqueued') {
      const notice = {type:'notice', event, role:'User', author:data.message.participant,
        text:`${data.message.participant ? display(data.message.participant) : 'Participant'} queued a follow-up`};
      pending.set(event.event_id, notice);
      add(notice);
    } else if (tag === 'SessionQueuedMessageResolved') {
      const notice = pending.get(data.queue_event_id);
      if (notice) {
        notice.text += ' · ' + data.outcome.toLowerCase();
        notice.resolution = event;
        pending.delete(data.queue_event_id);
      }
    } else if (tag === 'RelatedSessionMessageRecorded' && data.direction === 'received') {
      const message = data.message;
      if (!['instruction', 'result', 'progress', 'error'].includes(message.kind)) continue;
      const block = {type:'handoff', event, session:message.source_session_id, turn:message.caused_by_turn_id,
        text:message.text, report:message.kind === 'result'};
      const proof = block.report && (event.attributes?.['belltower.report'] ?? reportSources?.[event.event_id]);
      if (proof?.message_id && proof.request_event_id && message.source_branch_id && message.caused_by_turn_id) {
        const key = JSON.stringify([event.session_id, event.branch_id, message.source_session_id,
          message.source_branch_id, message.caused_by_turn_id, proof.message_id]);
        const delivery = {event, requestEventId:proof.request_event_id};
        const group = reports.get(key);
        if (group) {
          group.deliveries.push(delivery);
          continue;
        }
        block.deliveries = [delivery];
        reports.set(key, block);
      }
      add(block);
    } else if (tag === 'ContextCompacted') {
      const fallback = data.reason?.includes('summary=fallback_digest');
      const count = Number.isInteger(data.messages_before) && Number.isInteger(data.messages_after)
        ? ` · ${data.messages_before} → ${data.messages_after} messages` : '';
      const text = data.status === 'failed' ? 'Context compaction failed.'
        : fallback ? 'Context summary used a fallback. The turn continued.' : 'Context compacted' + count;
      const failed = summaryFailures.get(event.turn_id);
      if (failed && fallback) Object.assign(failed, {type:'notice', event, text});
      else add({type:'notice', event, text});
      summaryFailures.delete(event.turn_id);
    } else if (tag === 'SessionError') {
      // Older journals also emitted a SessionError for the capped maintenance call.
      // Its original record remains in the trace, alongside the completion.
      if (!(summaryFailures.has(event.turn_id) && data.message?.includes('context summary ended with MaxTokens; continuing with a deterministic digest'))) {
        add({type:'notice', event, text:data.message});
      }
    } else if (tag === 'TurnFinished') {
      paused = data.status === 'failed';
      add({type:'finish', event, status:data.status, reason:data.finish_reason ?? null});
    }
  }
  // Only unresolved items need a bubble. Dispatch commits the actual message
  // separately, so replay must not repeat its text.
  for (const item of pending.values()) {
    Object.assign(item, messageContent(item.event.payload.SessionQueuedMessageEnqueued.message),
      {type:'message', queued:paused ? 'Queued · waiting after failure' : 'Queued'});
  }
  const head = queueHead === undefined ? paused && pending.values().next().value : pending.get(queueHead);
  if (head) head.canDispatch = true;
  return blocks;
}

const basename = path => String(path).split(/[\\/]/).at(-1);
export function toolLabel(data) {
  const args = data.arguments || {};
  if (data.tool_name === 'shell' && typeof args.command === 'string') return args.command;
  const action = {read:'Read', write:'Write', edit:'Edit', list:'List', search:'Search'}[data.tool_name] || data.tool_name;
  return typeof args.path === 'string' && args.path
    ? `${action} ${basename(args.path) || args.path}` : action;
}

export function toolOutcome(item) {
  return item.result?.payload.ToolExecutionFinished.result ?? item.data?.result;
}

export function activitySummary(items) {
  const tools = items.filter(item => item.type !== 'reasoning');
  if (!tools.length) return {label:'Recorded reasoning', failed:0, missing:0};

  const changed = new Set();
  const read = new Set();
  const commands = [];
  let other = 0;
  let failed = 0;
  let missing = 0;

  for (const item of tools) {
    const result = toolOutcome(item);
    const {tool_name:name, arguments:args} = item.data;
    const path = args?.path || result?.output?.path;
    if (!result) missing += 1;
    else if (result.is_error) failed += 1;
    else if (name === 'shell') commands.push(args?.command || result.output?.command);
    else if (name === 'read' && path) read.add(path);
    else if ((name === 'edit' || name === 'write') && path) changed.add(path);
    else other += 1;
  }

  const labels = [];
  if (changed.size) labels.push(changed.size === 1 ? `Updated ${basename([...changed][0])}` : `Updated ${changed.size} files`);
  if (read.size) labels.push(read.size === 1 ? `Read ${basename([...read][0])}` : `Read ${read.size} files`);
  if (commands.length === 1) {
    const command = commands[0];
    labels.push(command && command.length <= 65 && !command.includes('\n') ? `Ran ${command}` : 'Ran a command');
  } else if (commands.length) {
    labels.push(`Ran ${commands.length} commands`);
  }
  if (other) labels.push(`${other} ${labels.length ? 'other ' : ''}tool ${other === 1 ? 'call' : 'calls'}`);
  if (!labels.length) {
    const single = tools.length === 1 && toolLabel(tools[0].data);
    labels.push(single && single.length <= 65 && !single.includes('\n')
      ? single : `${tools.length} tool ${tools.length === 1 ? 'call' : 'calls'}`);
  }
  return {label:labels.join(' · '), failed, missing};
}

// Prefer the reviewer's own labeled findings whenever a report includes them.
export function reportExcerpt(text) {
  const heading = /(?:^|\n)(?:#{1,6}\s+)?(?:\*\*)?(?:computed results|findings|conclusion):(?:\*\*)?[^\S\r\n]*(?:\r?\n|$)/i.exec(text);
  if (heading) return text.slice(heading.index + heading[0].length).trim() || text;
  const report = /(?:^|\n)(?:#{1,6}\s+|\*\*)(?:report|results|findings|conclusion)\b[^\r\n]*\r?\n/i.exec(text);
  return report ? text.slice(report.index).trim() : text;
}
