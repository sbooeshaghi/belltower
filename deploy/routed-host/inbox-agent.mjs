import {sameBrowserSession} from './home.mjs';
import {agentActivity, liveClient, wireTime} from './assets/live.mjs';
import {conversation, isContextMaintenance, updateToolRequests} from './assets/thread.mjs';

const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;

function taskPath({id,branch}) {
  if (!uuid.test(id) || !uuid.test(branch)) throw new Error('Invalid host task.');
  return '/sessions/'+id;
}

// Keep the TLS cookie jar and host participant local to this connection. A Mac
// host may map its owner's ORCID to a different local participant.
export async function connectAgent({pin,subject,connection,signal}) {
  if (!/^[a-f0-9]{64}$/.test(pin) || !subject || !sameBrowserSession(connection)) throw new Error('Reconnect to your OpenSci account.');
  const init = {cache:'no-store',redirect:'error',signal};
  const [directory,peer] = await Promise.all([fetch('/connect/desktop/account',init),fetch('/connect/hosts/'+pin,init)]);
  if (!directory.ok || peer.status === 401) throw new Error('Sign in again to connect to your host.');
  const owner = await directory.json();
  if (owner.connection !== connection || owner.subject !== subject || !owner.hosts.some(h => h.pin === pin)) {
    throw new Error('Choose a host you own.');
  }
  if (!peer.ok) throw new Error('This host is unavailable. Reconnect when it is online.');
  const host = await peer.json();
  if (host.connection !== connection) throw new Error('Your OpenSci sign-in changed.');
  const {openWorkspaceSession} = await import('./transport.mjs');
  signal?.throwIfAborted();
  const {request, account} = await openWorkspaceSession(pin,host);
  const participant = account.subject;
  function fetcher(path, options) {
    if (!sameBrowserSession(connection)) throw Object.assign(new Error('Your OpenSci sign-in changed.'),{status:401});
    return request(path,{...options,signal:options.signal ?? signal});
  }
  const root = liveClient(null,undefined,'',participant,fetcher);
  async function workspace(space) {
    const mode = await root.json('/api/workspace'+(space ? '?'+new URLSearchParams({space}) : ''));
    const {hosted} = mode;
    if (!participant || hosted.account.subject !== participant || (hosted.account.orcid || participant) !== subject ||
        hosted.host_owner?.subject !== participant || (space && hosted.space !== space)) {
      throw new Error('Choose a host you own.');
    }
    return mode;
  }
  const initial = await workspace();
  const spaces = initial.hosted.spaces.filter(s => !s.chat_only && s.owner === participant)
    .map(({id,name,host_folders,native}) => ({id,name,host_folders:!!host_folders,native:!!native}));
  if (!spaces.length) throw new Error('Create a folder on this host first.');
  const clients = new Map();
  const refreshKeys = new Set();
  function client(space) {
    if (!spaces.some(s => s.id === space)) throw new Error('Choose a folder you own.');
    if (!clients.has(space)) clients.set(space,liveClient(null,undefined,'/w/'+encodeURIComponent(space),participant,fetcher));
    return clients.get(space);
  }

  // Every task operation, including streaming and child decisions, uses
  // this scope. The gateway resolves a child to its actual root before use.
  function privateClient(task, {target=task,validate,signal:scope,denied} = {}) {
    client(task.space);
    taskPath(task);
    const prefix = '/w/'+encodeURIComponent(task.space);
    const base = prefix+taskPath(target);
    const query = target.id === task.id ? 'private=1' : 'private=1&private_root='+task.id;
    return liveClient(null,undefined,prefix,participant,async (url,options) => {
      validate?.();
      if (url.split('?',1)[0] !== base && !url.startsWith(base+'/')) throw new Error('Choose the current task.');
      const signals = [signal,scope,options.signal].filter(Boolean);
      const response = await fetcher(url+(url.includes('?') ? '&' : '?')+query,
        {...options,signal:AbortSignal.any(signals)});
      if (response.status === 401 || response.status === 403)
        denied?.(new Error('Task access changed. Reconnect or open it on the host.'));
      return response;
    });
  }

  async function checkBranch(task,live) {
    const location = await live.json(taskPath(task)+'/location');
    if (location.root_session_id !== task.id || location.active_branch_id !== task.branch)
      throw new Error('Open the current branch on the host.');
  }

  async function verifyPrivate(task,eventId) {
    const live = privateClient(task,{signal:AbortSignal.timeout(15000)});
    const path = taskPath(task);
    if (eventId == null) return checkBranch(task,live);
    if (!uuid.test(eventId)) throw new Error('Invalid host event.');
    const event = await live.json(path+'/chat/events/'+eventId);
    if (event.session_id !== task.id || event.branch_id !== task.branch || event.event_id !== eventId ||
        event.payload.MessageAppended?.message.role !== 'Assistant')
      throw new Error('Could not verify this answer on the host.');
  }

  async function options(space = spaces[0].id) {
    const live = client(space);
    const mode = space === initial.hosted.space ? initial : await workspace(space);
    const {hosted,project_root:projectRoot} = mode;
    const refresh = refreshKeys.delete(space);
    let connections;
    try { ({connections} = await live.json('/connections'+(refresh ? '?refresh=true' : ''))); }
    catch (error) { if (refresh) refreshKeys.add(space); throw error; }
    connections.sort((a,b) => Number(b.id === hosted.connection_id) - Number(a.id === hosted.connection_id));
    return {spaces,space,projectRoot,canBrowse:Boolean(hosted.project_folders),
      models:{connections,catalog:live.catalog,endpoints:live.endpoints},
      listProjects:(path,after) => live.json('/projects?'+new URLSearchParams({path,after:after || ''}))};
  }

  // The session reservation and message admission each compare their own
  // receipt. A deliberate retry must reuse the original timestamp as well.
  function promptMessage({prompt,operation,createdAt}) {
    if (!uuid.test(operation) || !Number.isFinite(createdAt) || !prompt?.trim()) throw new Error('Missing agent request details.');
    return {role:'User',participant,message_id:operation,created_at:wireTime(new Date(createdAt)),parts:[{Text:{text:prompt}}]};
  }
  function post(task,message) {
    if (!Number.isSafeInteger(task.settingsRevision))
      throw Object.assign(new Error('Choose the model again before sending.'),{code:'settings_changed'});
    return privateClient(task).json(taskPath(task)+'/message?expected_settings_revision='+task.settingsRevision,
      {branch_id:task.branch,message});
  }
  async function create(input) {
    const {space,project,model,operation,onCreated} = input;
    const message = promptMessage(input);
    const live = client(space);
    const {session,branch} = await live.json('/sessions',{
      request_id:operation,display_name:'Agent task',account_task:true,audience:[],...(project != null ? {project} : {}),
      ...(model ? {connection_id:model.connection_id,model_id:model.model_id} : {})
    });
    const task = {space,id:session.session_id,branch:branch.branch_id,settingsRevision:session.settings_revision_id};
    // Apply provider route and retention choices before the first prompt,
    // just as a hosted draft does. A retry must not skip this step.
    if (model?.picker_retention || model?.provider_endpoint) task.settingsRevision=await configure(task,model);
    await onCreated?.(task);
    await post(task,message);
    return task;
  }

  async function configure(task,model) {
    if (!Number.isSafeInteger(task.settingsRevision)) throw new Error('Reopen the model picker.');
    try {
      const path=taskPath(task)+'?expected_settings_revision='+task.settingsRevision;
      const {session} = await privateClient(task).json(path,{reset_model_to_default:false,...model,branch_id:task.branch});
      return session.settings_revision_id;
    } catch (error) {
      // A stale route disclosure or revision refused this *settings* write.
      if (error.status===409) {
        // The picker reads the workspace cache, separate from this task client.
        client(task.space).invalidateModelCatalog();
        error.code='settings_changed';
      }
      throw error;
    }
  }
  return {
    options,create,configure,verifyPrivate,
    async revision(task) {
      return (await privateClient(task).json(taskPath(task)+'/reasoning')).revision;
    },
    async providerKeys() {
      const mode = await workspace();
      if (!mode.hosted.account.can_manage_provider_keys) throw new Error('The host owner manages provider keys.');
      return root;
    },
    credentialsChanged() {
      for (const live of clients.values()) live.invalidateModelCatalog();
      for (const {id} of spaces) refreshKeys.add(id);
    },
    // Only the requesting device holds this link. Keep its task scope and
    // the actor fixed through every file read, terminal operation and refresh.
    browser(task,validate,signal,denied) {
      const path = taskPath(task);
      const live = privateClient(task,{validate,signal,denied});
      return {
        live,participant,
        usage:() => live.json(path+'/task-usage'),
        setBudget:budget => live.json(path+'/budget',{branch_id:task.branch,budget}),
        checkBranch:() => checkBranch(task,live),
        async workflow() {
          const {inspection} = await live.json(path+'/workflow');
          const current = inspection.nodes.find(n => n.session.session_id === task.id);
          if (current?.active_branch_id !== task.branch) throw new Error('Open the current branch on the host.');
          return {nodes:inspection.nodes,root:{session:current.session,branch:task.branch}};
        }
      };
    },
    send(task) { return post(task,promptMessage(task)); },
    watch(task) { return watchOperation(privateClient(task),target => privateClient(task,{target}),participant,task,signal); },
    stop(task) {
      if (!uuid.test(task.turn)) throw new Error('Select a running turn.');
      return privateClient(task).json(taskPath(task)+'/cancel',{branch_id:task.branch,turn_id:task.turn,reason:'Stopped by operator'});
    },
    approve(task) {
      const {approval,approved} = task;
      if (approval.root !== task.id || approval.rootBranch !== task.branch || typeof approved !== 'boolean')
        throw new Error('Review the current approval.');
      return privateClient(task,{target:approval}).json(taskPath(approval)+'/approve',{
        branch_id:approval.branch,
        call_id:approval.call_id,tool_name:approval.tool_name,request_seq:approval.seq,automatic_for_chat:false,
        decision:{[approved ? 'Approved' : 'Denied']:{decided_at:wireTime(),decided_by:participant,scope:'Once',source:{kind:'human'}}}
      });
    },
    answer(task) {
      const {ask,response} = task;
      if (ask.branch !== task.branch || ask.id !== task.id) throw new Error('Review the current question.');
      return privateClient(task).json(taskPath(task)+'/answer',{call_id:ask.call_id,request_seq:ask.seq,participant,response});
    }
  };
}

// Replay and live delivery use one journal reader. Never trust the latest reply
// in a session: another client can also use this host task.
async function watchOperation(live,childClient,participant,task,lifetime) {
  const {id,branch,operation,onUpdate} = task;
  taskPath(task);
  if (!uuid.test(operation)) throw new Error('Missing agent request identity.');
  const done = new AbortController();
  const signal = AbortSignal.any([done.signal,lifetime,task.signal].filter(Boolean));
  const view = {tools:new Map(),approvals:new Map()};
  const state = {operation,activity:'',turn:null,approvals:[],ask:null,terminal:null,reason:null};
  let queued, candidate, model, poll;
  let children = [], childError = false;
  function publish() {
    if (signal.aborted) return;
    if (state.terminal) done.abort();
    onUpdate(childError && !state.terminal ? {...state,status:'Reconnecting…'} : {...state});
  }
  function approval(event,args) {
    const {tool_name,call_id,snapshot} = event.payload.ToolApprovalRequested;
    return {root:id,rootBranch:branch,id:event.session_id,branch:event.branch_id,tool_name,call_id,
      seq:event.seq_id,args:args ?? snapshot?.redacted_arguments_preview};
  }
  async function childApproval(event) {
    const prior = children.find(item => item.seq === event.seq_id && item.id === event.session_id);
    if (prior) return prior;
    const item = approval(event);
    const source = event.attributes?.['tool.request_event_id'];
    if (!uuid.test(source)) throw new Error('Review this subagent request on the host.');
    const call = await childClient(item).json(taskPath(item)+'/chat/events/'+source,undefined,signal);
    const tool = call.payload.ToolCallRequested;
    if (call.session_id !== item.id || call.branch_id !== item.branch || call.event_id !== source ||
        tool?.tool_name !== item.tool_name || tool.call_id !== item.call_id)
      throw new Error('Review this subagent request on the host.');
    item.args = tool.arguments;
    return item;
  }
  // The host lists outstanding decisions for the entire tree, including
  // nested children that already suspended before this device reconnected.
  async function refreshChildren() {
    poll = null;
    if (signal.aborted) return;
    try {
      const pending = await live.json(taskPath(task)+'/approvals',undefined,signal);
      const next = await Promise.all(pending.filter(event => event.session_id !== id).map(childApproval));
      if (signal.aborted) return;
      if (childError || next.length !== children.length || next.some((item,i) => item !== children[i])) {
        childError = false;
        children = next;
        state.approvals = state.approvals.filter(item => item.id === id).concat(children);
        publish();
      }
    } catch (error) {
      if (signal.aborted) return;
      if (error.status === 401 || error.status === 403) return done.abort();
      childError = true;
      children = [];
      state.approvals = state.approvals.filter(item => item.id === id);
      publish();
    }
    if (!signal.aborted) poll = setTimeout(refreshChildren,3000);
  }
  function receive(event) {
    if (event.session_id !== id || event.branch_id !== branch) return;
    const p = event.payload;
    const message = p.MessageAppended?.message;
    const submitted = message || p.SessionQueuedMessageEnqueued?.message;
    if (submitted?.role === 'User' && submitted.message_id === operation && submitted.participant === participant) {
      if (p.SessionQueuedMessageEnqueued) {
        queued = event.event_id;
        state.activity = 'Queued';
        return publish();
      }
      state.turn = event.turn_id;
      // Give short tasks time to finish without polling for children.
      poll = setTimeout(refreshChildren,3000);
    }
    const resolved = p.SessionQueuedMessageResolved;
    if (queued && resolved?.queue_event_id === queued && resolved.outcome === 'Dropped') {
      state.cursor = event.seq_id;
      state.terminal = 'dropped';
      state.reason = resolved.reason;
      return publish();
    }
    const start = p.TurnStarted;
    if (start && !state.turn && start.resumed_from_call_id) {
      const call = start.resumed_from_call_id;
      if ((start.source === 'ApprovalResume' && state.approvals.some(a => a.id === id && a.call_id === call)) ||
          (start.source === 'InputResume' && state.ask?.call_id === call)) {
        state.turn = event.turn_id;
        state.approvals = children;
        state.ask = null;
      }
    }
    if (!state.turn || event.turn_id !== state.turn) return;
    if (p.SessionSpawned && poll) {
      clearTimeout(poll);
      void refreshChildren();
    }
    updateToolRequests(view,event);
    const activity = agentActivity(state.activity,event);
    const call = p.CompletionRequested || p.CompletionFinished;
    if (start || (call && !isContextMaintenance(call.llm_call_ordinal))) model = event;
    if (message) {
      candidate = message.role === 'Assistant' && !message.parts.some(part => part.ToolCall) ? event : null;
    }
    if (p.TurnFinished) {
      // Use the same committed model, visible message parts and finish as
      // the host transcript. Never retain chunks or tool output for return.
      const blocks = conversation([model,candidate,event].filter(Boolean));
      const {status,reason} = blocks.at(-1);
      state.turn = null;
      if (status === 'awaiting_approval') {
        state.approvals = Array.from(view.approvals,([key,request]) =>
          approval(request,view.tools.get(key)?.payload.ToolCallRequested.arguments)).concat(children);
      } else if (status === 'awaiting_input') {
        const request = [...view.tools.values()].reverse().find(e => e.turn_id === event.turn_id && e.payload.ToolCallRequested.tool_name === 'ask');
        if (request) {
          const {call_id,arguments:{question,choices}} = request.payload.ToolCallRequested;
          state.ask = {id,branch,call_id,seq:request.seq_id,question,choices:choices || []};
        }
      } else {
        state.terminal = status;
        state.cursor = event.seq_id;
        state.reason = reason;
        state.approvals = [];
        const reply = blocks.find(block => block.type === 'message');
        if (status === 'completed' && reply?.text)
          state.answer = {id:candidate.event_id,text:reply.text,model:reply.model ?? null};
      }
      candidate = model = null;
    } else if (activity === state.activity && !start) return;
    state.activity = activity;
    publish();
  }
  // A sealed link advances only after delivering the previous operation.
  // Never advance it for a partial replay or an in-flight request.
  const cursor = Number.isSafeInteger(task.cursor) && task.cursor > 0 ? task.cursor : null;
  try {
    await live.watch(id,cursor,signal,receive,status => { state.status = status; publish(); });
  } finally {
    done.abort();
    clearTimeout(poll);
    if (!state.terminal && !lifetime?.aborted && !task.signal?.aborted)
      onUpdate({...state,approvals:[],ask:null,turn:null});
  }
}
