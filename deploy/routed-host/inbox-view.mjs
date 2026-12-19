import {projectDialogHTML,projectPicker} from './assets/chat-start.mjs';
import {bindModelPicker} from './assets/model-picker.mjs';
import {accountMessage, approvalControls, participantAvatar, questionControls} from './assets/app.mjs';
import {button, dropdown, element, showPicker} from './assets/dom.mjs';
import {audience} from './inbox-crypto.mjs';
import {roomName} from './inbox-directory.mjs';

const initial = {subject:'', name:'', rooms:[], room:null, devices:[], deviceId:null, messages:[], hosts:[], online:false, loading:true, error:''};
const deliveryLabels = {queued:'Queued', uncertain:'Delivery unconfirmed', failed:'Could not send'};
const members = (room, subject) => room.people.filter(person => person.subject !== subject);
const personName = person => person.name || person.subject;
const messageKey = message => `${message.author}:${message.operation || message.seq}`;

function label(node, value) {
  if (node.textContent !== value) node.textContent = value;
}

function avatar(person) {
  const node = participantAvatar(personName(person),'person:' + person.subject);
  node.title = personName(person);
  return node;
}

export function mount(root, actions, draftStore) {
  const $ = id => root.getElementById(id);
  const timeline = $('thread');
  const editor = $('message-input');
  const composer = $('composer');
  const chatMenu = dropdown($('chat-menu'), {align:'start'});
  const addAgent = $('add-agent');
  const contactDialog = $('contact-dialog');
  const groupDialog = $('group-dialog');
  const devicesDialog = $('devices-dialog');
  const confirmDialog = $('confirm-dialog');
  const agentDialog = $('agent-dialog');
  const dialogs = [contactDialog, groupDialog, devicesDialog, confirmDialog, agentDialog];
  const drafts = new Map();
  const selected = new Set();
  const sending = new Set();
  const rows = new Map();
  const busy = new WeakSet();
  let state = initial;
  let generation = 0;
  let confirmation;
  let deviceSignature, roomSignature;
  let addressed = false;

  $('recording').hidden = true;
  $('chat-menu').querySelector('.scope-options').replaceChildren($('block-direct'),$('leave-group'));
  $('task-people').querySelector('.roster').append($('remove-agent'));
  const container = element('div');
  timeline.append($('room-state'), $('load-older'), container, $('message-status'));
  timeline.before($('inbox-error'));
  $('live-actions').append($('agent-decisions'), $('agent-requests'), $('agent-delivery'));
  addAgent.className = 'compose-control';
  addAgent.replaceChildren($('chat-agent').querySelector('svg').cloneNode(true), 'Add agent');
  composer.querySelector('.chat-context').append(addAgent);
  $('chat-folder').setAttribute('aria-controls','draft-project-dialog');
  label($('mention-agent'), '@agent');
  $('mention-agent').setAttribute('aria-label','Address agent');
  $('mention-agent').title = 'Address agent';
  editor.removeAttribute('aria-autocomplete');
  editor.removeAttribute('aria-controls');

  function showError(errorNode, text) {
    label(errorNode, text);
    errorNode.hidden = !text;
  }

  function openDialog(dialog) {
    showError(dialog.querySelector('[role="alert"]'), '');
    dialog.showModal();
  }

  for (const dialog of dialogs) {
    dialog.querySelector('[data-close]').addEventListener('click', () => dialog.close());
  }

  function contactChoices() {
    return state.rooms.filter(room => room.state === 'ready' && !room.group && room.people.length === 2)
      .flatMap(room => members(room, state.subject))
      .sort((left, right) => personName(left).localeCompare(personName(right)));
  }

  const currentDevice = () => state.devices.find(device => device.id === state.deviceId);
  const currentRoom = () => state.room?.id;
  const activeDialog = () => dialogs.findLast(dialog => dialog.open);

  // The controller reports expected failures and retains ownership of delivery.
  async function run(control, action, success) {
    if (control.disabled || busy.has(control)) return;
    const dialog = control.closest('dialog');
    const started = generation;
    busy.add(control);
    control.disabled = true;
    try {
      if ((await action()) !== false && started === generation) success?.();
    } catch {
      if (started === generation) showError((dialog?.open && dialog.querySelector('[role="alert"]')) || $('inbox-error'), 'That action could not be completed. Try again.');
    } finally {
      busy.delete(control);
      control.disabled = false;
      if (started === generation) updateControls();
    }
  }

  function confirmAction({title, detail, action, verb, fingerprint}) {
    label($('confirm-heading'), title);
    label($('confirm-detail'), detail);
    label($('confirm-action'), verb);
    $('verify-key').hidden = !fingerprint;
    label($('verify-expected'), fingerprint || '');
    $('verify-fingerprint').value = '';
    confirmation = {action, fingerprint};
    openDialog(confirmDialog);
    updateControls();
  }

  function blockConversation(room, name) {
    confirmAction({title:`Block ${name}?`, verb:'Block contact',
      detail:'This permanently closes your direct conversation and removes you from groups you share with this contact.',
      action:() => actions.membership('block', room.id)});
  }

  function renderRoom() {
    const {room, agent, otherAgents = []} = state;
    const roster = room ? members(room, state.subject) : [];
    const name = room ? roomName(roster, room.group) : state.unavailable ? 'Chat unavailable' : 'New chat';
    const device = currentDevice();
    const approved = device?.approved === true;
    const ready = room?.state === 'ready' && approved && !state.unavailable;
    const pending = room?.state === 'incoming' || room?.state === 'outgoing';
    const canBlock = !room?.group && roster.length === 1 && !state.unavailable;
    const hasMessages = ready && state.messages.length > 0;
    const unavailableHistory = Boolean(room?.last && !hasMessages && state.error);
    const offline = !state.online && !state.loading;
    label($('workspace-status'),offline ? 'Offline' : '');
    $('workspace-status').hidden = !offline;
    $('load-older').hidden = !(ready && state.more);
    composer.hidden = !ready;
    const sig = JSON.stringify([room?.id, room?.state, room?.group, room?.people, state.unavailable, approved, device?.id, hasMessages, state.loading, state.subject, state.online, unavailableHistory, agent?.host, agent?.online, otherAgents]);
    if (sig === roomSignature) return;
    roomSignature = sig;
    label($('title'), name);
    $('title').disabled = !ready || (!canBlock && !room.group);
    $('block-direct').hidden = !canBlock;
    $('leave-group').hidden = !room?.group;
    if ($('title').disabled) chatMenu.close();
    $('task-people').hidden = !ready;
    $('chat-group').hidden = !ready || !roster.length;
    const agentCount = Number(Boolean(agent)) + otherAgents.length;
    $('chat-agent').hidden = !ready || !agentCount;
    if (ready) {
      const people = room.people;
      const summary = $('participants');
      summary.setAttribute('aria-label', 'Members (' + people.length + ')');
      summary.title = people.map(personName).join(', ');
      summary.replaceChildren(...people.slice(0,3).map(avatar));
      if (people.length > 3) summary.append('+' + (people.length - 3));
      label($('chat-group').querySelector('span'), String(people.length));
      $('chat-group').title = people.length + ' people';
      $('chat-agent').title = agentCount === 1 ? '1 agent' : agentCount + ' agents';
      label($('chat-agent').querySelector('span'), roster.length || agentCount > 1 ? String(agentCount) : '');
      $('humans').replaceChildren(...people.map(person => {
        const row = element('div',null,'sidebar-item');
        const item = element('span',personName(person),'account-member');
        if (person.name) item.append(element('small',person.subject));
        row.append(avatar(person), item);
        return row;
      }));
      const agentRow = (host,owner) => {
        const row = element('div',null,'sidebar-item');
        const item = element('span',host,'account-member');
        item.append(element('small',owner));
        row.append($('chat-agent').querySelector('svg').cloneNode(true), item);
        return row;
      };
      $('agents').replaceChildren(...otherAgents.map(({host,owner}) => {
        const person = people.find(person => person.subject === owner);
        return agentRow(host, person ? personName(person) : owner);
      }));
      if (agent) $('agents').append(agentRow(agent.host,agent.online ? 'You' : 'You · Offline'));
    }
    const stateActions = $('state-actions');
    stateActions.replaceChildren();
    $('room-state').hidden = hasMessages;
    if (hasMessages) return;
    let heading, detail;
    if (pending) {
      heading = room.state === 'incoming' ? 'Contact request' : 'Request sent';
      detail = room.state === 'incoming' ? `${name} (${roster[0]?.subject}) would like to chat with you.` : `You can message ${name} once they accept your request.`;
      const choices = room.state === 'incoming' ? [['accept','Accept'], ['decline','Decline']] : [['withdraw','Withdraw request']];
      for (const [op, text] of choices) {
        const control = button(text, () => run(control, () => actions.membership(op, room.id)), 'control');
        control.disabled = !state.online;
        stateActions.append(control);
      }
      if (canBlock) {
        const block = button('Block contact', () => blockConversation(room, name), 'text-button');
        block.disabled = !state.online;
        stateActions.append(block);
      }
    } else if (room?.state === 'blocked' || state.unavailable) {
      heading = 'Chat unavailable';
      detail = typeof state.unavailable === 'string' ? state.unavailable : 'This chat is closed.';
    } else if (!approved && (device || room || (state.subject && !state.loading))) {
      heading = device ? 'Approve this device' : 'Messaging device unavailable';
      detail = device ? 'Compare the key fingerprint on an approved device before granting access.' : 'Check device access for this account.';
      stateActions.append(button('Messaging devices', showDevices, 'control'));
    } else if (unavailableHistory) {
      heading = 'Messages unavailable';
      detail = 'Reopen this chat to try again.';
    } else if (state.loading) {
      heading = 'Opening chat…';
    } else if (!room) {
      heading = 'Choose a chat';
      detail = 'Open a chat or add a contact by ORCID iD.';
    } else {
      heading = !roster.length && !room.group ? 'Your saved messages' : 'No messages yet';
    }
    label($('state-heading'), heading);
    label($('state-detail'), detail || '');
  }

  const nearLatest = () => timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < 70;
  const updateJump = () => { if (timeline.isConnected) $('jump-latest').hidden = nearLatest(); };
  $('jump-latest').onclick = () => { timeline.scrollTop = timeline.scrollHeight; };
  timeline.addEventListener('scroll', updateJump);
  new ResizeObserver(updateJump).observe(timeline);

  function renderMessages(reset) {
    if (reset) {
      rows.clear();
      container.replaceChildren();
    }
    const items = composer.hidden ? [] : state.messages;
    const nearBottom = nearLatest();
    const anchor = !nearBottom && Array.from(container.children).find(node => node.offsetTop + node.offsetHeight >= timeline.offsetTop + timeline.scrollTop);
    const before = anchor && anchor.getBoundingClientRect().top;
    const names = new Map(state.room?.people.map(person => [person.subject, personName(person)]));
    const replies = new Set(items.filter(m => m.replyTo && m.status === 'sent').map(m => m.author + ':' + m.replyTo));
    const previousLast = container.lastElementChild;
    const remaining = new Set(rows.keys());
    let insertion = container.firstElementChild;
    for (const message of items) {
      const key = messageKey(message);
      remaining.delete(key);
      const own = message.author === state.subject;
      const author = own ? 'You' : names.get(message.author) || message.author;
      const previous = rows.get(key);
      const locked = message.status === 'locked';
      const body = locked ? 'To read this message, transfer history from an approved device.' : message.text;
      const waiting = message.request && message.status === 'sent' && !replies.has(key);
      let row = previous;
      if (!previous || previous.body !== body || previous.author !== author || previous.status !== message.status ||
          previous.created !== message.created || previous.seq !== message.seq || previous.waiting !== waiting || previous.detail !== message.detail) {
        const node = accountMessage({author:message.author,name:author,own,text:body,
          agent:message.agent,agentName:message.agentName,model:message.model,at:message.created});
        const meta = node.querySelector('.message-meta');
        if (message.presence) node.classList.add('agent-presence');
        if (message.request) meta.append(element('span', 'Asked agent on ' + message.request + (waiting ? ' · No reply yet' : '')));
        if (message.failed) meta.append(element('span','Agent task failed','failed'));
        if (message.outcome) meta.append(element('span',{
          stopped:'Stopped',truncated:'Truncated · output limit',on_host:'Full answer on host',
        }[message.outcome]));
        if (message.source) {
          const {pin,space,id,branch,event} = message.source;
          const open = button('Open task', () => {
            if (!state.desktop) window.open('/connect/'+pin+'/workspace?'+new URLSearchParams({space,task:id}),'_blank','noopener');
          },'text-button');
          Object.assign(open.dataset,{taskSource:'',pin,space,id});
          open.title = 'Branch '+branch+(event ? ' · Event '+event : '');
          meta.append(open);
          if (event) {
            const details=element('details');
            details.className='task-source';
            details.append(element('summary','Source'),element('code',open.title));
            meta.append(details);
          }
        }
        const status = message.detail || deliveryLabels[message.status] || (own && !message.presence && !message.agent && message.status === 'sent' ? 'Sent' : '');
        if (status) meta.append(element('span', status));
        let select;
        if (!message.presence && message.status === 'sent' && message.seq && body) {
          select = button('Quote', () => {
            if (selected.has(key)) selected.delete(key);
            else selected.add(key);
            updateSelection();
          }, 'compose-control');
          select.dataset.quote = '';
          select.setAttribute('aria-label', 'Quote message from ' + author);
          meta.append(select);
        } else {
          selected.delete(key);
        }
        if (own && deliveryLabels[message.status] && message.operation) {
          if (message.status !== 'queued') {
            const retry = button('Retry', () => run(retry, () => actions.retry(message.operation)), 'text-button');
            meta.append(retry);
          }
          meta.append(button('Remove from outbox', () => confirmAction({title:'Remove this message from the outbox?',
            detail:message.request ? 'This also disconnects your agent. If the host already accepted the request, work may continue there.' :
              message.status === 'uncertain' ? 'If the original send succeeded, the message can still appear in the chat.' : 'This device will stop retrying this message.',
            verb:'Remove from outbox', action:() => actions.cancel(message.operation)}), 'text-button'));
        }
        row = {node, select, body, author, waiting, detail:message.detail, status:message.status, created:message.created, seq:message.seq};
        rows.set(key, row);
        if (previous?.node === insertion) insertion = insertion.nextElementSibling;
        previous?.node.remove();
      }
      if (row.node !== insertion) container.insertBefore(row.node, insertion);
      insertion = row.node.nextElementSibling;
    }
    for (const key of remaining) {
      rows.get(key).node.remove();
      rows.delete(key);
      selected.delete(key);
    }
    if (reset || nearBottom) timeline.scrollTop = timeline.scrollHeight;
    else if (anchor?.isConnected) timeline.scrollTop += anchor.getBoundingClientRect().top - before;
    if (!reset && previousLast && container.lastElementChild !== previousLast && previousLast.isConnected) label($('message-status'), 'New messages available.');
    updateJump();
  }

  function renderDevices() {
    label($('transfer-status'),state.transferStatus || '');
    $('transfer-status').hidden = !state.transferStatus;
    const signature = JSON.stringify([state.devices, state.deviceId, state.subject, state.name, state.online, state.transferring]);
    if (signature === deviceSignature) return;
    deviceSignature = signature;
    label($('device-account'), state.name && state.name !== state.subject ? `${state.name} · ${state.subject}` : state.subject);
    const list = $('device-list');
    list.replaceChildren();
    const current = currentDevice();
    const approvedCount = state.devices.filter(device => device.approved).length;
    const devices = [...state.devices].sort((a, b) => Number(b.id === state.deviceId) - Number(a.id === state.deviceId));
    if (!devices.length) {
      list.append(element('p', 'No messaging devices available for this account.', 'muted'));
    }
    for (const device of devices) {
      const thisDevice = device.id === state.deviceId;
      const name = device.name || 'Browser';
      const entry = element('section', '', 'device-entry');
      const title = element('header');
      const heading = element('div');
      const status = [thisDevice && 'This device', device.approved ? 'Approved' : 'Awaiting approval'].filter(Boolean).join(' · ');
      heading.append(element('strong', name), element('small', status));
      title.append(heading);
      const controls = element('div', '', 'action-buttons');
      if (current?.approved && !device.approved && device.fingerprint) {
        const verify = button('Verify key', () => confirmAction({title:`Verify ${name}`,
          detail:'Compare this fingerprint with the one shown on the device you want to approve. Approve only a device you recognize and have requested.',
          verb:'Approve device', fingerprint:device.fingerprint, action:() => actions.device('approve', device.id)}), 'control');
        verify.disabled = !state.online;
        controls.append(verify);
      }
      if (current?.approved && device.approved && !thisDevice) {
        const transfer = button('Transfer history', () => confirmAction({title:'Transfer history to '+name+'?',
          detail:'This device will give '+name+' access to the messages it can read in all your current conversations. Keep Belltower open until the transfer finishes.',
          verb:'Transfer history', action:() => { void actions.transfer(device); }}), 'control');
        transfer.disabled = !state.online || state.transferring;
        controls.append(transfer);
      }
      if (current?.approved && (!device.approved || approvedCount > 1)) {
        const revoke = button('Revoke', () => confirmAction({title:`Revoke ${name}?`,
          detail:'This device will stop receiving new messages. It can retain messages it has already read.',
          verb:'Revoke device', action:() => actions.device('revoke', device.id)}), 'text-button');
        revoke.disabled = !state.online;
        controls.append(revoke);
      }
      title.append(controls);
      entry.append(title);
      if (thisDevice && device.fingerprint) {
        entry.append(element('p', 'Key fingerprint', 'muted'), element('code', device.fingerprint, 'fingerprint'));
        if (!device.approved) entry.append(element('p', 'Compare this fingerprint on an approved device.', 'muted'));
        else if (approvedCount === 1) entry.append(element('p', 'Approve another device before revoking this one.', 'muted'));
      }
      list.append(entry);
    }
  }

  function showDevices() {
    renderDevices();
    openDialog(devicesDialog);
  }

  function contact() { openDialog(contactDialog); }
  $('contact-form').addEventListener('submit', event => {
    event.preventDefault();
    const input = $('contact-orcid');
    void run(event.submitter, () => actions.newContact(input.value), () => {
      input.value = '';
      contactDialog.close();
    });
  });
  function group() {
    const list = $('group-people');
    list.replaceChildren();
    const contacts = contactChoices();
    for (const peer of contacts) {
      const check = element('input');
      check.type = 'checkbox';
      check.name = 'peers';
      check.value = peer.subject;
      const name = element('div', personName(peer));
      if (peer.name) name.append(element('small', peer.subject));
      const row = element('label');
      row.append(check, name);
      list.append(row);
    }
    if (contacts.length < 2) list.append(element('p', 'Add two or more contacts to start a group.', 'muted'));
    openDialog(groupDialog);
    updateControls();
  }
  $('group-form').addEventListener('change', updateControls);
  $('group-form').addEventListener('submit', event => {
    event.preventDefault();
    const peers = new FormData(event.currentTarget).getAll('peers').sort();
    void run(event.submitter, () => actions.createGroup(peers), () => {
      groupDialog.close();
    });
  });

  $('title').onclick = () => chatMenu.open($('title'));
  root.addEventListener('click', event => {
    if (timeline.isConnected && !$('task-people').contains(event.target)) $('task-people').open = false;
  });
  $('task-people').addEventListener('keydown', event => {
    if (event.key === 'Escape') { $('task-people').open = false; $('participants').focus(); }
  });
  $('block-direct').addEventListener('click', () => {
    chatMenu.close();
    const room = state.room;
    if (room && !room.group) blockConversation(room, roomName(members(room, state.subject)));
  });
  $('leave-group').onclick = () => {
    chatMenu.close();
    const room = state.room;
    if (room?.group) confirmAction({title:'Leave this group?',verb:'Leave group',
      detail:'You’ll lose access to this chat. Other members will keep the conversation.',
      action:() => actions.membership('leave',room.id)});
  };
  $('signout').onsubmit = event => {
    event.preventDefault();
    void run(event.submitter || $('signout').querySelector('button'), () => actions.logout());
  };
  $('verify-fingerprint').addEventListener('input', updateControls);
  $('confirm-form').addEventListener('submit', event => {
    event.preventDefault();
    if (confirmation) void run(event.submitter, confirmation.action, () => confirmDialog.close());
  });
  confirmDialog.addEventListener('close', () => {
    if (!confirmDialog.isConnected || confirmDialog.open) return;
    confirmation = null;
    $('verify-fingerprint').value = '';
    label($('verify-expected'), '');
  });
  $('load-older').addEventListener('click', event => run(event.currentTarget, () => actions.loadOlder?.()));
  const host = $('agent-host');
  const chooseModel = bindModelPicker({manageKeys:actions.manageKeys});
  root.body.insertAdjacentHTML('beforeend',projectDialogHTML);
  const folders = $('draft-project-dialog');
  const models = $('model-dialog');
  function closePickers() {
    folders.close();
    models.close();
  }
  let options, revision = 0, adding;
  const destination = () => ({revision:state.agent?.revision ?? null,audience:audience(state.room)});
  function renderHosts() {
    const pin = host.value;
    host.replaceChildren(new Option('Choose a host',''));
    for (const item of state.hosts) {
      const choice = new Option((item.name || item.pin) + (item.online ? '' : ' (offline)'), item.pin);
      choice.disabled = !item.online;
      host.add(choice);
    }
    host.disabled = !state.hosts.some(item => item.online);
    $('host-note').hidden = !host.disabled;
    if (state.hosts.some(item => item.pin === pin && item.online)) host.value = pin;
    else if (pin) void loadOptions();
  }

  async function loadOptions() {
    const attempt = ++revision, pin = host.value;
    options = null;
    updateControls();
    label($('options-status'), pin ? 'Connecting…' : '');
    if (!pin) return;
    try {
      const result = await actions.agentOptions(pin);
      if (attempt !== revision || !agentDialog.open) return;
      options = result;
      label($('options-status'), '');
    } catch (error) {
      if (attempt !== revision) return;
      label($('options-status'), error.message || 'Could not reach this host.');
    }
    updateControls();
  }

  addAgent.onclick = () => {
    adding = destination();
    showError(agentDialog.querySelector('[role="alert"]'), '');
    host.value = '';
    renderHosts();
    const connected = state.hosts.filter(item => item.online);
    if (connected.length === 1) host.value = connected[0].pin;
    showPicker(agentDialog,addAgent,undefined,'end');
    void loadOptions();
    void actions.refreshHosts?.();
  };
  host.onchange = loadOptions;
  function folderDefaults({space,spaces,models}) {
    return {space,place:spaces.length > 1 ? spaces.find(s=>s.id===space)?.name : null,
      project:null,model:models.connections[0]?.default_model ?
        {connection_id:models.connections[0].id,model_id:models.connections[0].default_model} : null};
  }
  $('agent-form').onsubmit = event => {
    event.preventDefault();
    if (!options || !host.value) return;
    const config = {...adding,pin:host.value,...folderDefaults(options)};
    void run($('apply-agent'), () => actions.addAgent(currentRoom(),config), () => {
      resetAddress();
      agentDialog.close();
    });
  };
  agentDialog.onclose = () => { revision++; options = null; };

  // The same folder browser, searchable model catalog, and route selection
  // used by the hosted composer. Never keep live host clients in chat state.
  async function editAgent(anchor,pick) {
    const room = currentRoom(), agent = state.agent, attempt = ++revision;
    if (!agent || agent.busy) return;
    const target = destination();
    const active = () => attempt === revision && room === currentRoom() &&
      state.agent?.pin === agent.pin && state.agent.space === agent.space && !state.agent.busy;
    const {pin,space,place,project,model} = agent;
    const save = async changes => {
      if (!active()) return false;
      const defaults = changes.space && changes.space !== space
        ? folderDefaults(await actions.agentOptions(pin,changes.space))
        : {space,place,project,model};
      return active() && actions.addAgent(room,{...target,pin,...defaults,...changes});
    };
    await run(anchor,async () => {
      const settings = await actions.agentOptions(pin,space);
      if (anchor===$('change-model') && agent.id) {
        target.expectedRevision=await actions.hostRevision(room,agent.revision);
      }
      if (active()) pick(settings,save,active);
    });
  }
  $('change-model').onclick = event => {
    const anchor = event.currentTarget;
    void editAgent(anchor,({models:client},save,active) => {
      if (!client.connections.length) {
        actions.manageKeys();
        return;
      }
      void chooseModel({anchor,client,session:state.agent.model,active,choose:model=>save({model})});
    });
  };
  $('chat-folder').onclick = event => {
    const anchor = event.currentTarget;
    void editAgent(anchor,({spaces,space,canBrowse,projectRoot,listProjects},save) => {
      const selected = spaces.find(s=>s.id===space);
      const location = $('project-location');
      location.hidden = folders.querySelector('ul').hidden = folders.querySelector('footer').hidden = !canBrowse;
      location.querySelector('output').dataset.root = selected?.native || selected?.host_folders ? 'Host folders' : selected?.name;
      const choose = (project,next=space) => {
        if (state.agent?.space===next && state.agent.project===project) return;
        if (!state.agent?.id) return run(anchor,()=>save({space:next,project}));
        confirmAction({title:'Change folder?',verb:'Change folder',
          detail:'The agent will start a new task here. This conversation stays intact.',
          action:()=>save({space:next,project})});
      };
      const places = $('draft-environment');
      places.replaceChildren(...spaces.filter(s=>s.id!==space).map(s => button(
        s.host_folders ? 'Host folders · Only you' : s.name, () => { folders.close(); choose(null,s.id); },'folder-choice')));
      places.hidden = !places.childElementCount;
      $('new-isolated').hidden = false;
      $('new-isolated').onclick = () => { folders.close(); choose(null); };
      const open = projectPicker(folders,projectRoot,canBrowse ? listProjects : null,choose);
      open(state.agent.project || '',anchor);
    });
  };
  $('stop-turn').onclick = event => run(event.currentTarget, () => actions.stopAgent(currentRoom()));
  let pendingQuestion, pendingApprovals;
  function renderRequests(agent) {
    const requests = $('agent-requests');
    const ask = agent?.ask, approvals = agent?.approvals;
    // Ordinary messages must not replace a focused input or an in-flight decision.
    if (pendingQuestion === ask && pendingApprovals === approvals) return;
    pendingQuestion = ask;
    pendingApprovals = approvals;
    requests.replaceChildren();
    const room = currentRoom();
    for (const approval of approvals || []) {
      const row = element('div',null,'live-action');
      const title = approval.id !== agent.id ? 'Subagent requests approval' : 'Approval requested';
      row.append(element('strong',title+' · '+approval.tool_name));
      approvalControls(row,approval.tool_name,approval.args,
        approved=>actions.approveAgent(room,approval,approved));
      requests.append(row);
    }
    if (ask) {
      const form = element('form',null,'live-action');
      questionControls(form,ask,response=>actions.answerAgent(room,ask,response));
      requests.append(form);
    }
    requests.hidden = !requests.childElementCount;
  }

  function renderAgent(link) {
    const agent = state.agent;
    const caption = $('chat-workspace-label');
    label(caption, agent ? agent.host : 'Encrypted');
    caption.previousElementSibling.querySelector('use').setAttribute('href',agent ? '#i-globe' : '#i-key');
    caption.title = agent ? 'Agent host · ' + agent.host : 'End-to-end encrypted';
    addAgent.hidden = Boolean(link);
    const remove = $('remove-agent');
    remove.hidden = !link;
    remove.onclick = () => {
      $('task-people').open = false;
      const room = currentRoom();
      const action = () => actions.removeAgent(room,link?.pending?.operation,link?.revision);
      if (link?.pending || link?.unavailable) {
        confirmAction({title:'Remove agent?',verb:'Remove agent',action,
          detail:'Work may continue on the host. New answers will no longer be sent to this chat.'});
      } else void run(remove,action,resetAddress);
    };
    $('change-model').hidden = $('chat-folder').hidden = $('mention-agent').hidden = !agent;
    $('stop-turn').hidden = !agent?.canStop;
    const folder = agent?.project == null ? agent?.place || 'Chat folder' : agent.project || 'Root folder';
    $('chat-folder').title = folder;
    label($('chat-folder').querySelector('span'),folder.split('/').at(-1));
    label($('change-model'),agent?.needsModel ? 'Choose model' : agent?.model?.model_id || 'Host default');
    const activity = link?.status || (agent?.busy ? 'Working…' : '');
    $('agent-activity').hidden = !activity;
    label($('agent-activity'),activity);
    const decisions = $('agent-decisions');
    decisions.hidden = !link?.actions?.length;
    decisions.replaceChildren(...(link?.actions || []).map(action => {
      const control = button(action.label, () => run(control, () => action.run()),'control');
      return control;
    }));
    if (agent && !agent.online && state.online) {
      const retry = button('Refresh host', () => run(retry, () => actions.refreshHosts()),'control');
      decisions.append(retry);
      decisions.hidden = false;
    }
    renderRequests(agent);
  }

  function resetAddress() {
    addressed = false;
    selected.clear();
    $('quote-preview').open = false;
    updateSelection();
    updateControls();
  }

  function updateSelection() {
    const count = selected.size;
    $('quote-preview').hidden = $('clear-selection').hidden = !count;
    label($('selection-count'), count + (count === 1 ? ' quote' : ' quotes'));
    const quotes = [];
    for (const message of state.messages) {
      const key = messageKey(message);
      const row = rows.get(key);
      if (!row?.select) continue;
      const active = selected.has(key);
      row.select.hidden = !state.agent;
      row.node.toggleAttribute('data-selected', active);
      row.select.setAttribute('aria-pressed', String(active));
      if (active) {
        const from = message.agent ? 'Agent via ' + row.author : row.author;
        quotes.push((from + '\n' + row.body).replace(/\r\n?/g,'\n').split('\n').map(line => '> ' + line).join('\n'));
      }
    }
    label($('agent-quotes'),quotes.join('\n\n'));
    $('mention-agent').setAttribute('aria-pressed',String(addressed));
    $('agent-delivery').hidden = !addressed && !count;
    label($('delivery-detail'), addressed && !state.agent ? 'Agent unavailable. Cancel @agent to send just to this chat.' :
      addressed ? 'Sending to ' + state.agent.host + ' and this chat. The answer returns here.' :
      count ? 'Choose @agent to include quotes in an agent request.' : '');
    $('cancel-agent').hidden = !addressed;
    $('live-actions').hidden = $('agent-delivery').hidden && $('agent-decisions').hidden && $('agent-requests').hidden;
  }

  function updateControls() {
    const disable = (id, condition) => {
      const control = $(id);
      control.disabled = Boolean(condition) || busy.has(control);
    };
    const {agent,online} = state;
    const unavailable = !online || !agent?.online;
    disable('block-direct', !online);
    disable('leave-group', !online);
    disable('send-message', composer.hidden || sending.has(currentRoom()) || !editor.value.trim() ||
      (addressed && (unavailable || agent.busy || agent.needsModel)));
    disable('add-agent', !online);
    disable('remove-agent', !online);
    disable('change-model', !online || agent?.busy);
    disable('chat-folder', !online || agent?.busy);
    disable('mention-agent', !addressed && (unavailable || agent?.busy || agent?.needsModel));
    $('agent-requests').inert = unavailable;
    disable('stop-turn', unavailable);
    disable('apply-agent', !online || !options || !host.value || agent?.busy);
    const group = $('group-people').querySelectorAll('input:checked').length;
    disable('create-group', group < 2 || group > 15 || !online);
    if (confirmation && confirmDialog.open) {
      disable('confirm-action', !online || (confirmation.fingerprint && $('verify-fingerprint').value.trim() !== confirmation.fingerprint));
    }
    label($('compose-status'), !online ? (addressed ? 'Offline' : 'Queued until online') :
      agent && !agent.online ? 'Agent offline' : '');
  }

  $('mention-agent').onclick = () => {
    addressed = !addressed;
    updateSelection();
    updateControls();
    editor.focus();
  };
  $('clear-selection').onclick = () => {
    selected.clear();
    updateSelection();
    editor.focus();
  };
  $('cancel-agent').onclick = () => { resetAddress(); editor.focus(); };
  // A tab has its own drafts. Restore text only, never selections or permission
  // to address an agent. Load them once, after the device is approved.
  let loaded = false, draftWrite = Promise.resolve(), draftVersion = 0, draftError = '';
  async function restoreDrafts() {
    if (loaded) return;
    const started = generation;
    try {
      const saved = await draftStore.read('drafts');
      if (started !== generation) return;
      for (const [id,draft] of saved || []) drafts.set(id,draft);
    } catch {
      draftError = 'Could not restore saved drafts on this device.';
    }
    loaded = true;
  }
  function saveDraft(id, text) {
    drafts.delete(id);
    if (text) drafts.set(id,{text,people:audience(state.room)});
    const version = ++draftVersion;
    // Coalesce rapid input and serialize encryption so that an old edit
    // cannot overwrite a later edit or resurrect an already sent message.
    draftWrite = draftWrite.then(async () => {
      if (draftVersion !== version) return;
      const recent = [...drafts];
      if (recent.length) await draftStore.write('drafts',recent);
      else await draftStore.remove('drafts');
      if (draftError && editor.isConnected) showError($('inbox-error'),state.error || '');
      draftError = '';
    }).catch(() => {
      draftError = 'Could not save drafts. Copy your text before leaving.';
      if (editor.isConnected) showError($('inbox-error'),draftError);
    });
  }
  async function navigate(url) {
    const started = generation;
    await draftWrite;
    if (generation === started && (!draftError || window.confirm(draftError+' Leave this page?'))) location.assign(url);
  }
  editor.addEventListener('input', () => {
    if (!composer.hidden && currentRoom()) saveDraft(currentRoom(),editor.value);
    updateControls();
  });
  editor.addEventListener('keydown', event => {
    if (event.key === 'Enter' && !event.shiftKey && !event.isComposing && ($('enter-to-send').checked || event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (!$('send-message').disabled) composer.requestSubmit($('send-message'));
    }
  });
  composer.addEventListener('submit', event => {
    event.preventDefault();
    const room = currentRoom();
    const text = editor.value;
    if (!room || $('send-message').disabled || sending.has(room) || !text.trim()) return;
    // Only the deliberate @ control authorizes host work. Text is never parsed as a command.
    const target = destination();
    const request = addressed ? {...target,prompt:text,quotes:$('agent-quotes').textContent} : undefined;
    const draft = drafts.get(room);
    const started = generation;
    void run($('send-message'), async () => {
      sending.add(room);
      try {
        const accepted = await actions.send(request ? '@agent ' + text : text,room,target.audience,request);
        if (accepted !== false && generation === started) {
          if (currentRoom() === room && request) resetAddress();
          if (drafts.get(room) === draft) {
            saveDraft(room,'');
            if (currentRoom() === room) editor.value = '';
          }
        }
      } finally {
        if (generation === started) sending.delete(room);
      }
    });
  });

  function clear() {
    generation++;
    revision++;
    draftVersion++;
    drafts.clear();
    sending.clear();
    confirmation = null;
    for (const dialog of dialogs) if (dialog.open) dialog.close();
    for (const id of ['contact-orcid','verify-fingerprint','message-input']) $(id).value = '';
    for (const id of ['verify-expected','confirm-heading','confirm-detail','group-people','participants','humans','agents','message-status','options-status']) $(id).replaceChildren();
    $('participants').title = '';
    host.replaceChildren();
    closePickers();
    deviceSignature = roomSignature = undefined;
    state = initial;
    render({...initial, loading:false},true);
  }

  function render(next, force = false) {
    if (state.subject && state.subject !== next.subject) clear();
    const previous = state;
    // A broken link can offer recovery, but it cannot receive prompts or control a turn.
    state = {...initial, ...next, agent:next.agent?.unavailable ? null : next.agent};
    if (next.agent?.unavailable && agentDialog.open) agentDialog.close();
    const reset = force || previous.room?.id !== currentRoom() || previous.room?.state !== state.room?.state ||
      (state.room && audience(previous.room) !== audience(state.room)) || Boolean(state.unavailable);
    if (reset) {
      chatMenu.close();
      $('task-people').open = false;
      if (agentDialog.open) agentDialog.close();
      if ($('inspector').open) $('inspector').close();
      label($('message-status'), '');
      const draft = drafts.get(currentRoom());
      editor.value = draft && state.room.state === 'ready' && audience(state.room) === draft.people ? draft.text : '';
    }
    if (reset || previous.agent?.pin !== state.agent?.pin) closePickers();
    if (reset) {
      addressed = false;
      selected.clear();
      $('quote-preview').open = false;
    }
    showError($('inbox-error'),state.error || draftError);
    const dialog = activeDialog();
    if (dialog) showError(dialog.querySelector('[role="alert"]'),state.error || '');
    renderRoom();
    renderAgent(next.agent);
    renderMessages(reset);
    if (agentDialog.open && previous.hosts !== state.hosts) renderHosts();
    renderDevices();
    updateSelection();
    updateControls();
  }

  return {browseModels:client => chooseModel({client,readOnly:true}),render, clear, contact, group, devices:showDevices, restoreDrafts, navigate};
}
