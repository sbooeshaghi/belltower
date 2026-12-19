import {bindChatTrays,bindTaskUsage,budgetEditor,taskFiles} from './assets/app.mjs';
import {fileBrowser} from './assets/file-browser.mjs';
import {workspaceTerminals} from './assets/terminal.mjs';
import {agentNavigation,workflowLabel} from './assets/agent-graph.mjs';
import {$,button,element} from './assets/dom.mjs';

// A shared answer is never a file grant. Only the requesting device can
// read task usage. Load the workflow and files lazily when the tray opens.
export function conversationBrowser(agents,desktop) {
  let binding, target, pending;
  const home = $('browser-home');
  const hint = $('browser-empty');
  const graph = agentNavigation({graph:$('agent-tree'),select(id) {
    if (desktop || !target || !target.nodes.some(n => n.session.session_id === id)) return;
    const {pin,space} = binding;
    window.open('/connect/'+pin+'/workspace?'+new URLSearchParams({space,task:id}),'_blank','noopener');
  }});
  const terminals = workspaceTerminals(() => target);
  const available = () => Boolean(target?.root.session.project_root && target.root.session.project_root !== '/no-files');
  const base = () => available() ? target.root.session.project_root.replaceAll('\\','/').replace(/\/+$/,'')+'/' : '/';
  const files = taskFiles({current:() => available() ? target : null,browser:() => browser,base});
  const browser = fileBrowser(page => {
    const side = $('browser-panel');
    const folder = page.kind === 'files' && (!page.path || page.path.endsWith('/'));
    terminals.hide();
    if (!available() || page.kind !== 'files' || folder) files.close();
    side.replaceChildren();
    side.hidden = !['terminal','matches'].includes(page.kind);
    $('details-body').hidden = !folder;
    $('upload-file').hidden = !folder;
    $('graph-panel').hidden = page.kind !== 'graph';
    if (page.kind === 'graph') void refresh();
    if (!available()) return;
    if (folder) void files.openFolder(page.path);
    else if (page.kind === 'files') files.preview(page.path);
    else if (page.kind === 'terminal') terminals.show(page,side);
    else if (page.kind === 'matches') side.append(element('h3','Matching files'),
      ...page.paths.map(path => browser.link(path.slice(base().length),path)));
  },{dispose:terminals.close,allowWorkspaceTools:available,base,directory:files.directory});
  const trays = bindChatTrays({browser,refresh:() => refresh(true)});
  const usage = bindTaskUsage();
  function adapter(link) {
    return agents.browser(link.room,link.id,link.controller.signal,error => unavailable(link,error));
  }
  async function refreshUsage(link) {
    const request = link.usageRequest = {};
    try {
      const snapshot = await (await adapter(link)).usage();
      if (link !== binding || request !== link.usageRequest) return;
      link.usageMissing = false;
      link.snapshot = snapshot;
      usage.draw({id:link.id,snapshot,editable:true,showInAccount:true});
      $('usage-subagents').hidden = false;
    } catch {
      if (link !== binding || request !== link.usageRequest) return;
      link.usageMissing = true;
      usage.draw({id:link.id,snapshot:link.snapshot,missing:true});
    }
  }
  $('session-usage').addEventListener('click',() => {
    if (binding?.usageMissing && !binding.unavailable) void refreshUsage(binding);
  });
  $('edit-budget').onclick = () => {
    const link = binding;
    const row = link?.snapshot?.sessions.find(row => row.session_id === link.id);
    if (!row) return;
    budgetEditor('Task limits','Time and spend include this chat and its subagents.',row.budget,[],async budget => {
      if (link !== binding) throw new Error('Reopen Limits in the chat you want to edit.');
      await (await adapter(link)).setBudget(budget);
      if (link === binding) void refreshUsage(link);
    });
  };
  $('usage-subagents').onclick = () => {
    browser.openGraph();
    trays.toggleDetails(true);
  };

  function display(message) {
    $('workspace-scope').hidden = $('file-location').hidden = !available();
    for (const page of home.querySelectorAll('[data-page]'))
      page.hidden = page.dataset.page === 'graph' ? !target : !available();
    hint.hidden = available();
    hint.textContent = message;
  }
  function reset() {
    terminals.reset();
    binding?.controller.abort();
    binding = pending = target = null;
    usage.draw();
    $('budget-dialog').close();
    $('usage-subagents').hidden = true;
    files.resetListing();
    files.resetFolder();
    files.close();
    delete $('agent-tree').dataset.pin;
    delete $('agent-tree').dataset.space;
    graph.update(null,null,null,[]);
    browser.reset();
  }
  function unavailable(link,error) {
    if (link !== binding) return;
    reset();
    binding = {...link,snapshot:null,unavailable:true,controller:new AbortController()};
    display(error.message || 'Could not open the task.');
    hint.append(' ',button('Retry',() => {
      binding.unavailable = false;
      display('Opening task…');
      void refreshUsage(binding);
      void refresh();
    },'text-button'));
  }
  async function refresh(reopen = false) {
    if (!binding?.id || binding.unavailable || pending) return;
    const link = pending = binding;
    try {
      if (target && browser.page()?.kind !== 'graph') {
        if (reopen) await target.checkBranch();
        if (link === binding) files.refresh();
        return;
      }
      const client = target || await adapter(link);
      if (link !== binding) return;
      const {nodes,root} = await client.workflow();
      if (link !== binding) return;
      target = {...client,root,nodes};
      display('This task has no folder.');
      Object.assign($('agent-tree').dataset,{pin:link.pin,space:link.space});
      graph.update(null,link.id,link.id,nodes.map(node => ({
        id:node.session.session_id,parent:node.session.parent_session_id,
        name:node.session.session_id === link.id ? 'Main chat' : node.session.display_name || 'Subagent',
        status:workflowLabel(node),objective:node.session.objective
      })));
    } catch (error) {
      unavailable(link,error);
    } finally { if (pending === link) pending = null; }
  }
  function update({room,agent,online,otherAgents}) {
    const id = online && agent?.online && agent.id || null;
    const key = JSON.stringify([room?.id,id,agent?.pin,agent?.space,agent?.branch]);
    if (binding?.key !== key) {
      reset();
      binding = {key,room:room?.id,id,pin:agent?.pin,space:agent?.space,controller:new AbortController()};
      trays.leaveFocus();
      trays.renderTrays();
      if (id) {
        display('Opening task…');
        if (!$('details').hidden) void refresh();
      }
    }
    if (id) {
      // Refresh on selection and turn transitions, never on every human
      // message or stream fragment. A late response cannot cross tasks.
      const phase = agent.ask || agent.approvals?.[0] ? 'waiting' : agent.busy ? 'working' : 'idle';
      if (!binding.unavailable && binding.phase !== phase) {
        binding.phase = phase;
        void refreshUsage(binding);
      }
    } else display(agent?.id ? 'Reconnect to browse task files.' :
      agent?.unavailable || otherAgents?.length && !agent ? 'No folder is shared with you in this chat.' :
      agent ? 'Ask the agent a question to start its task.' : 'This conversation has no folder.');
  }
  function refreshVisible() {
    if (!document.hidden && !$('details').hidden && $('settings-page').hidden && target) void refresh();
  }
  const timer = setInterval(refreshVisible,5000);
  document.addEventListener('visibilitychange',refreshVisible);
  return {trays,update,reset,clear() {
    clearInterval(timer);
    document.removeEventListener('visibilitychange',refreshVisible);
    reset();
  }};
}
