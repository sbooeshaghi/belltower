// A tab is a personal view of a recorded session. Only closed session IDs are saved.
const outcomes = {
  completed:'Finished', failed:'Failed', cancelled:'Stopped', abandoned:'Stopped',
  awaiting_approval:'Needs approval', awaiting_input:'Needs input',
};
const busy = {Working:'Working', CancelRequested:'Stopping', WaitingOnInput:'Needs input', WaitingOnApproval:'Needs approval'};
const turnLabel = status => Object.hasOwn(outcomes, status) ? outcomes[status] : 'Idle';
export const canClose = status => ['Finished','Failed','Stopped'].includes(status);
const needsAttention = status => status === 'Needs approval' || status === 'Needs input';

export function openParent(item, nodes, closed, root) {
  let parent = item.parent;
  while (parent && closed.has(parent)) parent = nodes.get(parent)?.parent;
  return nodes.has(parent) ? parent : root;
}

export function workflowLabel(node) {
  return Object.hasOwn(busy,node.runtime_state) ? busy[node.runtime_state]
    : turnLabel(node.latest_turn_status || node.session.status?.toLowerCase());
}

export function eventLabel(event) {
  const p = event.payload;
  if (p.TurnStarted) return 'Working';
  if (p.ToolApprovalRequested) return 'Needs approval';
  if (p.TurnFinished) return turnLabel(p.TurnFinished.status);
  if (p.SessionEnded) return Object.hasOwn(outcomes,p.SessionEnded.reason) ? outcomes[p.SessionEnded.reason] : 'Finished';
}

export function captureLabel(session) {
  if (session.health?.incomplete_tail || session.health?.malformed_records) return 'Incomplete capture';
  const life = session.lifecycle;
  if (life?.state === 'terminal_observed') {
    if (['cancelled','turn_aborted','abandoned'].includes(life.signal)) return 'Stopped';
    return life.signal === 'failed' ? 'Failed' : 'Finished';
  }
  const boundary = session.events.findLast(event => event.entry.line === life?.line)?.entry;
  if (boundary?.title === 'turn.finished') return turnLabel(boundary.status);
  return life?.state === 'open' ? 'Open at capture' : 'Unknown';
}

function control(label, action, id, callback) {
  const button = document.createElement('button');
  button.type = 'button';
  button.textContent = label;
  button.dataset.action = action;
  button.dataset.id = id;
  button.onclick = callback;
  return button;
}

export function agentNavigation({tabs, graph, select, tint}) {
  let storageKey, closed = new Set(), nodes = new Map(), root, current, signature;
  let writable = true;
  function readClosed() {
    try {
      const saved = JSON.parse(localStorage.getItem(storageKey));
      return new Set(Array.isArray(saved) ? saved.filter(id => typeof id === 'string') : []);
    } catch { return new Set(closed); }
  }
  function remember(id, hide) {
    if (closed.has(id) === hide) return;
    if (storageKey && writable) closed = readClosed();
    if (hide) closed.add(id); else closed.delete(id);
    if (storageKey && writable) try {
      if (closed.size) localStorage.setItem(storageKey, JSON.stringify([...closed]));
      else localStorage.removeItem(storageKey);
    } catch { writable = false; }
    signature = null;
  }
  function close(id) {
    const item = nodes.get(id);
    if (!item || id === root || !canClose(item.status)) return;
    remember(id, true);
    if (id === current) select(openParent(item, nodes, closed, root));
    else draw();
    tabs.querySelector('[aria-current="true"]')?.focus({preventScroll:true});
  }
  function draw() {
    const previous = document.activeElement;
    const focused = tabs?.contains(previous) ? tabs : graph.contains(previous) ? graph : null;
    const children = new Map();
    const buttons = [];
    for (const item of nodes.values()) {
      if (!children.has(item.parent)) children.set(item.parent, []);
      children.get(item.parent).push(item);
      if (!tabs || closed.has(item.id)) continue;
      const group = document.createElement('span');
      group.className = 'agent-tab';
      const tab = control(item.name, 'select', item.id, () => select(item.id));
      tab.className = 'session';
      tab.title = item.objective || item.name;
      tab.setAttribute('aria-current', String(item.id === current));
      tint?.(tab, item.id);
      group.append(tab);
      if (item.id !== root && canClose(item.status)) {
        const dismiss = control('×', 'close', item.id, () => close(item.id));
        dismiss.className = 'agent-dismiss';
        dismiss.title = 'Close tab for ' + item.name;
        dismiss.setAttribute('aria-label', dismiss.title);
        group.append(dismiss);
      }
      buttons.push(group);
    }
    function branch(item) {
      const li = document.createElement('li');
      const row = control('', 'open', item.id, () => select(item.id, 'graph'));
      row.setAttribute('aria-current', String(item.id === current));
      const label = document.createElement('span');
      label.className = 'agent-name';
      label.textContent = item.name;
      const status = document.createElement('small');
      status.textContent = item.status + (closed.has(item.id) ? ' · Tab closed' : '');
      row.title = item.objective || item.name;
      row.append(label, status);
      li.append(row);
      const descendants = children.get(item.id);
      if (descendants?.length) {
        const list = document.createElement('ul');
        list.append(...descendants.map(branch));
        li.append(list);
      }
      return li;
    }
    tabs?.replaceChildren(...buttons);
    graph.replaceChildren(...(nodes.has(root) ? [branch(nodes.get(root))] : []));
    if (focused) {
      const same = [...focused.querySelectorAll('button')].find(b =>
        b.dataset.id === previous.dataset.id && b.dataset.action === previous.dataset.action);
      (same || (tabs || graph).querySelector('[aria-current="true"]'))?.focus({preventScroll:true});
    }
  }
  return {
    reveal(id) { remember(id, false); },
    update(scope, rootId, selectedId, entries) {
      const key = tabs && scope && rootId ? 'belltower.agent-tabs.' + JSON.stringify([scope,rootId]) : null;
      if (key !== storageKey || rootId !== root) {
        storageKey = key; closed = new Set();
        if (key) closed = readClosed();
        signature = null;
      }
      root = rootId; current = selectedId;
      for (const item of entries) {
        if (item.id === current || item.id === root || needsAttention(item.status)) remember(item.id, false);
      }
      const next = JSON.stringify([root, current, entries]);
      if (next === signature) return;
      signature = next;
      nodes = new Map(entries.map(item => [item.id,item]));
      draw();
    },
  };
}
