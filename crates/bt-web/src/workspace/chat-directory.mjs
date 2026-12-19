// Also bundled verbatim into the desktop's isolated WebKit content world.
// Slots preserve the host's real chat buttons, unread markers and action menus.
(() => {
  const css = `
    :host{display:block;min-width:0;color:var(--ink,#292b28);font:inherit}
    :host([hidden]),[hidden]{display:none!important}
    button,select{font:inherit;color:inherit;cursor:pointer}
    button{border:0;background:transparent;text-align:left}
    button:focus-visible,select:focus-visible{outline:2px solid #528575;outline-offset:-2px}
    .head{display:flex;align-items:center;justify-content:space-between;padding:0 6px 4px;color:var(--muted,#676a65);font-size:12px;font-weight:600}
    .head>span{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    input{box-sizing:border-box;width:100%;margin:2px 0 6px;padding:6px 8px;color:inherit;background:var(--paper,Canvas);border:1px solid var(--line,#d5d9d2);border-radius:6px;font:inherit}
    .empty{margin:8px;color:var(--muted,#676a65);font-size:12px}
    .group{width:25px;height:25px;border-radius:5px;display:grid;place-items:center;color:inherit}
    .group:hover,.group[aria-pressed=true]{background:var(--tint,#e9ebe7);color:var(--ink,#292b28)}
    .group svg{width:15px;height:15px;fill:none;stroke:currentColor;stroke-width:1.5;stroke-linecap:round}
    .line{display:flex;align-items:center;min-height:32px;position:relative;min-width:0;border-radius:7px;padding-right:23px}
    .line:hover,.line.current{background:var(--tint,#e9ebe7)}
    .line>.globe{position:absolute;right:7px;top:8px;cursor:pointer}
    .line>.counts{display:flex;align-items:center;gap:2px;padding-left:7px;color:var(--muted,#676a65);font-size:11px;font-variant-numeric:tabular-nums;cursor:pointer}
    .counts .robot:not(:first-child){margin-left:4px}
    slot{display:contents}
    ::slotted(.chat-row),.line>.entry{flex:1;min-width:0}
    .members,.robot,.globe,.folder,.computer,.locked-folder,.bookmark{width:15px;height:15px;flex:none;fill:none;stroke:currentColor;stroke-width:1.55;stroke-linecap:round;stroke-linejoin:round}
    .preview{position:fixed;inset:auto;margin:0;box-sizing:border-box;width:min(304px,calc(100vw - 16px));padding:10px 12px;
      border:1px solid var(--line,#dededb);border-radius:13px;background:var(--paper,Canvas);color:var(--ink,CanvasText);
      box-shadow:0 5px 20px #0001,0 1px 3px #00000008;font:inherit;font-size:13px;line-height:19px;pointer-events:none;z-index:100}
    .preview>div{display:flex;align-items:center;gap:8px;min-width:0}
    .preview>div+div{margin-top:5px;color:var(--muted,#60625e)}
    .preview span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    .preview .caption{font-weight:550;display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;white-space:normal;overflow-wrap:anywhere}
    .preview time{margin-left:auto;color:var(--muted,#60625e);font-size:12px;align-self:flex-start;flex:none}
    .entry{display:flex;align-items:center;gap:8px;width:100%;min-height:30px;padding:5px 8px;border-radius:6px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    .entry:hover{background:var(--tint,#e9ebe7)}
    .line.offline{opacity:.5;filter:grayscale(1);cursor:default}
    .line.offline:hover{background:transparent}
    .offline .entry,.offline>.globe{pointer-events:none;cursor:default}
    .place{box-sizing:border-box;display:flex;align-items:center;gap:9px;width:100%;padding:7px;border-radius:6px;font-size:13px;overflow-wrap:anywhere}
    .place:hover,.place:focus-visible{background:var(--tint,#e9ebe7)}
    .place[hidden]{display:none}
    .places h3{font-size:12px;margin:6px 7px 3px;font-weight:550}
    .places:not(:has(.place:not([hidden]))){display:none}
    .hosts .locked-folder,.hosts .folder{margin-right:6px;vertical-align:-3px;color:var(--muted,#59665e)}
    .place.create::before{content:'+';font-size:18px;width:16px;text-align:center;line-height:16px}
    .place[aria-current]::after{content:'✓';margin-left:auto;color:var(--brand,#255441)}
    .place:disabled:not([aria-current]){opacity:.55;cursor:default}
    .hosts{overflow-x:auto}
    table{width:100%;border-collapse:collapse;font-size:13px}
    th,td{text-align:left;border-bottom:1px solid var(--line,#d9dcd7);padding:12px 8px;vertical-align:middle;overflow-wrap:anywhere}
    tr>:first-child{padding-left:0}tr>:last-child{padding-right:0}
    th{font-size:12px;font-weight:550;color:var(--muted,#59665e)}
    .hosts button{padding:0;display:inline-flex;align-items:center;gap:7px;font-weight:550}
    .hosts button:hover:not(:disabled){color:var(--brand,#295242);text-decoration:underline}
    .hosts button:disabled{opacity:.6;cursor:default}
    .hosts button svg{flex:none}
    .hosts td:nth-child(4){white-space:nowrap;color:var(--muted,#59665e)}
    .hosts td.online::before{content:'';display:inline-block;width:6px;height:6px;border-radius:50%;background:#528575;margin-right:5px;vertical-align:middle}
    .hosts small{display:block;margin-top:3px;color:var(--muted,#59665e);font-size:12px}
    .hosts .actions{text-align:right}
    .hosts .actions button{white-space:nowrap;font-size:12px;font-weight:450;color:var(--muted,#59665e)}
    .entry .name{min-width:0;overflow:hidden;text-overflow:ellipsis}
    .entry[aria-current]{background:var(--tint,#e9ebe7);font-weight:600}
    .entry[data-unread]{font-weight:600}
    .entry[data-unread]::after{content:'';width:6px;height:6px;border-radius:50%;margin-left:auto;background:var(--brand,#295242);flex:none}
    .person{display:grid;place-items:center;flex:none;width:20px;height:20px;border-radius:50%;background:var(--tint,#e6eae5);color:var(--muted,#53605a);font-size:9px;font-weight:650}
    .workspace-actions{display:flex;gap:8px;flex-wrap:wrap;margin-bottom:22px}
    .control{border:1px solid var(--line,#d9dcd7);border-radius:6px;background:var(--paper,Canvas);padding:6px 12px}
    .control.primary{background:var(--action,#295242);border-color:transparent;color:white}
    h3{margin:24px 0 4px;font-size:13px;font-weight:600;color:var(--muted,#59665e)}
    .setting{display:flex;width:100%;box-sizing:border-box;align-items:center;justify-content:space-between;gap:12px;padding:13px 0;border-bottom:1px solid var(--line,#d9dcd7)}
    .setting button{flex:none}
    .host-title{margin:0;padding:10px 7px 5px;color:var(--muted,#676a65);font-weight:500;line-height:20px;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
    .host-section+.host-section{margin-top:12px}
    label{display:flex;align-items:center;gap:6px;position:relative;min-width:0;cursor:pointer;border-radius:6px;padding:5px 8px}
    label:hover{background:var(--tint,#e9ebe7)}
    label:focus-within{outline:2px solid var(--brand,#487360);outline-offset:-2px}
    .value::after{content:'⌄';margin-left:5px;color:var(--muted,#686864);font-size:11px}
    .value{display:block;font-size:12px;font-weight:450;line-height:1.5;overflow:hidden;white-space:nowrap;text-overflow:ellipsis}
    select{position:absolute;inset:0;width:100%;height:100%;opacity:0}
    select option,select optgroup{color:CanvasText;background:Canvas}
  `;
  function node(tag, text, cls) {
    const el = document.createElement(tag);
    if (text !== undefined) el.textContent = text;
    if (cls) el.className = cls;
    return el;
  }
  function icon(kind, color) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
    svg.setAttribute('viewBox','0 0 24 24');
    svg.setAttribute('class',kind); svg.setAttribute('aria-hidden','true');
    if (color) svg.style.color = color;
    svg.innerHTML = kind === 'members'
      ? '<circle cx="9" cy="8" r="3"/><path d="M3 19v-2a6 6 0 0 1 12 0v2m0-14a3 3 0 0 1 0 6m2 2a5 5 0 0 1 4 5"/>'
      : kind === 'robot'
      ? '<rect x="4" y="6" width="16" height="14" rx="4"/><path d="M12 6V3M2 11v4m20-4v4M9 11v2m6-2v2m-5 3h4"/>'
      : kind === 'computer'
      ? '<rect x="4" y="4" width="16" height="12" rx="2"/><path d="M2 20h20"/>'
      : kind === 'locked-folder'
      ? '<path d="M9 19H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h5l2 2h8a2 2 0 0 1 2 2v1M2 9h12"/><rect x="12" y="14" width="10" height="7" rx="1.5"/><path d="M14 14v-1a3 3 0 0 1 6 0v1"/>'
      : kind === 'bookmark'
      ? '<path d="M6 4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v17l-6-4-6 4Z"/>'
      : kind === 'globe'
      ? '<circle cx="12" cy="12" r="9.5"/><ellipse cx="12" cy="12" rx="4" ry="9.5"/><path d="M2.5 12h19"/>'
      : '<path d="M2.5 7V6a2 2 0 0 1 2-2h5l2.5 3h7.5a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2V7h19"/>';
    return svg;
  }
  const machine = entry => entry.device || entry.key === 'private' ? 'local' : entry.route?.match(/\/connect\/([a-f0-9]{64})/)?.[1] || entry.route || entry.key;
  const hostFolders = e => e.hostFolders || (e.native && !e.isolated);
  function hostColors(entries) {
    const hues = new Map([['local',158]]);
    for (const id of [...new Set(entries.map(machine))].sort()) {
      if (hues.has(id)) continue;
      let hash = 0;
      for (const c of id) hash = Math.imul(hash ^ c.charCodeAt(0),16777619);
      let hue = (hash >>> 0) % 360;
      for (let i = 0; i < 24 && [...hues.values()].some(h => Math.abs((hue-h+540)%360-180) < 30); ++i)
        hue = (hue+137)%360;
      hues.set(id,hue);
    }
    return entry => 'hsl('+hues.get(machine(entry))+' 62% 45%)';
  }
  function age(date) {
    const minutes = Math.floor((Date.now()-date)/60000);
    if (minutes < 1) return 'now';
    if (minutes < 60) return minutes+'m';
    if (minutes < 1440) return Math.floor(minutes/60)+'h';
    if (minutes < 10080) return Math.floor(minutes/1440)+'d';
    return new Date(date).toLocaleDateString(undefined,{month:'short',day:'numeric'});
  }
  function panel(host, isolated) {
    const root = host.attachShadow({mode:isolated ? 'closed' : 'open'});
    const content = node('div');
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(css); root.adoptedStyleSheets = [sheet];
    root.append(content);
    return content;
  }
  // Only the trusted local page and the isolated desktop world can invoke this adapter.
  let opening;
  window.setWorkspaceOpening = key => {
    const app = document.getElementById('app');
    if (!app) return;
    app.inert = Boolean(key);
    clearTimeout(opening);
    document.getElementById('opening-host')?.remove();
    // Keep other hosts' details out of this page's DOM.
    if (key) opening = setTimeout(() => {
      const status = node('p','Connecting to host…','opening-host');
      status.id = 'opening-host';
      status.setAttribute('role','status');
      app.after(status);
    }, 180);
  };
  window.mountDesktopDirectory = (send, isolated) => window.mountChatDirectory({
    isolated,
    messages:id => send({action:'messages',id:id || ''}),
    openHost:value => send({action:'ownedHost',value}),
    open:(value,kind,id) => kind === 'workspace' ? send({action:'switch',value})
      : send({action:'conversation',value,kind,id:id || ''}),
    remember:isolated ? (value,items) => send({action:'recent',value,items}) : null,
    publish:isolated ? null : items => send({action:'privateCatalog',items}),
    manage:() => send({action:'directory'}), join:() => send({action:'joinPage'}),
    archive:(value,mode) => send({action:'archive',value,mode}),
    create:() => send({action:'newPage'}), hosting:() => send({action:'hosting'}),
    signIn:() => send({action:'signin'}), signOut:() => send({action:'signout'}),
  });
  window.mountChatDirectory = ({isolated = false, open, openHost, remember, publish, manage, join, create, hosting, signIn, signOut, archive, messages}) => {
    const chats = document.getElementById('chats'), contacts = document.getElementById('contacts');
    const destination = document.getElementById('draft-destination');
    if (!chats) return;
    const list = panel(chats,isolated), chooser = destination && panel(destination,isolated);
    const folderHost = document.querySelector('#chat-draft #draft-environment');
    const environment = folderHost && panel(folderHost,isolated);
    const filter = document.getElementById('project-filter');
    function filterPlaces() {
      if (!environment) return;
      const term = filter?.value.trim().toLocaleLowerCase() || '';
      for (const row of environment.querySelectorAll('[data-place]')) {
        row.hidden = !row.textContent.toLocaleLowerCase().includes(term);
      }
    }
    filter?.addEventListener('input',filterPlaces);
    filter?.closest('dialog')?.addEventListener('close',() => { filter.value = ''; filterPlaces(); });
    const offline = e => !e.device && (e.online === false || owned.some(h => h.route === e.route && !h.online));
    const settingsHost = document.getElementById('workspace-directory');
    const settings = settingsHost && panel(settingsHost,isolated);
    const folderName = document.querySelector('#folder-settings:not([hidden]) #workspace-name');
    const oldHeading = document.getElementById('chats-title');
    if (oldHeading) oldHeading.hidden = true;
    let account, entries = [], archived = [], owned = [], active, lastVisit, signature, choices, settingsKey, signedOut, grouped = false;
    try { grouped = localStorage.getItem('belltower.chats.grouped') === 'true'; } catch {}
    const press = (label, action, cls) => {
      const button = node('button',label,cls);
      button.type = 'button';
      button.onclick = event => { if (!isolated || event.isTrusted) action(); };
      return button;
    };
    const nav = node('div',undefined,'head'), heading = node('span');
    const results = node('div'), search = node('input');
    const openMatch = new WeakMap();
    const localRows = new Map();
    let currentRow;
    function highlight(row) {
      if (currentRow === row) return;
      currentRow?.classList.remove('current');
      currentRow?.querySelector('.entry')?.removeAttribute('aria-current');
      currentRow = row;
      row?.classList.add('current');
      row?.querySelector('.entry')?.setAttribute('aria-current','page');
    }
    search.type = 'search'; search.placeholder = 'Find chats and people'; search.hidden = true;
    search.setAttribute('aria-label','Find a chat');
    const find = press('',() => setSearch(search.hidden),'group');
    find.title = 'Find a chat (⌘K / Ctrl+K)'; find.setAttribute('aria-label','Find a chat');
    find.setAttribute('aria-expanded','false');
    find.innerHTML = '<svg viewBox="0 0 18 18" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="m10.5 10.5 4 4"/></svg>';
    const group = press('',() => {
      grouped = !grouped;
      try { localStorage.setItem('belltower.chats.grouped',String(grouped)); } catch {}
      render();
    },'group');
    group.title = 'Group chats by host';
    group.setAttribute('aria-label',group.title);
    group.innerHTML = '<svg viewBox="0 0 18 18" aria-hidden="true"><path d="M2.5 4.5h12m-9 4.5h9m-9 4.5h9"/></svg>';
    const actions = node('div'), slot = node('slot');
    slot.name = 'contact-actions';
    actions.hidden = true;
    actions.append(slot);
    nav.append(heading,find,group); list.append(nav,search,actions,results);
    const preview = node('div',undefined,'preview');
    preview.setAttribute('role','tooltip');
    preview.hidden = true;
    if (preview.showPopover) preview.popover = 'manual';
    list.append(preview);
    let previewTimer;
    function dismissPreview() {
      clearTimeout(previewTimer);
      if (!preview.hidden) preview.hidePopover?.();
      preview.hidden = true;
    }
    function showPreview(row, title, folder, host, color, date) {
      dismissPreview();
      previewTimer = setTimeout(() => {
        if (!row.isConnected || !row.getClientRects().length) return;
        const header = node('div');
        header.append(node('span',title,'caption'));
        if (date) header.append(node('time',age(date)));
        preview.replaceChildren(header);
        for (const [kind,text] of [['folder',folder],['globe',host]]) {
          if (!text) continue;
          const line = node('div');
          line.append(icon(kind,kind === 'globe' && color),node('span',text));
          preview.append(line);
        }
        preview.hidden = false;
        preview.showPopover?.();
        const rect = row.getBoundingClientRect();
        const left = Math.min(innerWidth-preview.offsetWidth-8,rect.right+6);
        const top = left < rect.right ? (rect.bottom+preview.offsetHeight+8 < innerHeight ? rect.bottom+4 : rect.top-preview.offsetHeight-4) : rect.top;
        preview.style.left = Math.max(8,left)+'px';
        preview.style.top = Math.max(8,Math.min(innerHeight-preview.offsetHeight-8,top))+'px';
      },320);
    }
    for (const event of ['scroll','resize','blur','pointerdown']) window.addEventListener(event,dismissPreview,true);
    document.addEventListener('keydown',event => { if (event.key === 'Escape') dismissPreview(); },true);
    const startMessage = document.getElementById('draft-direct');
    if (messages && startMessage) {
      startMessage.removeAttribute('aria-controls');
      startMessage.title = 'Message a person or group';
    }
    let findingPeople = false, openedSidebar = false;
    startMessage?.addEventListener('click', event => {
      if (isolated && !event.isTrusted) return;
      if (messages && !signedOut) return messages();
      if (messages && signedOut && signIn && !contacts?.children.length) return signIn();
      search.value = '';
      setSearch(true, true);
    });
    function setSearch(open, people = false) {
      if (findingPeople && !people) chats.removeAttribute('data-find-people');
      findingPeople = people;
      actions.hidden = !people || active !== 'account';
      search.placeholder = people ? 'Find a person' : 'Find chats and people';
      search.setAttribute('aria-label',people ? 'Find a person' : 'Find a chat');
      search.hidden = !open; find.setAttribute('aria-expanded',String(open));
      if (open) {
        openedSidebar = document.getElementById('sidebar')?.hidden;
        if (openedSidebar) document.getElementById('show-sidebar')?.click();
        if (document.getElementById('notification-list')?.hidden === false) document.getElementById('back-chats')?.click();
        render(); search.focus(); search.select();
      }
      else { search.value = ''; render(); find.focus(); }
    }
    search.oninput = () => render();
    search.onkeydown = event => {
      if (event.isComposing || (isolated && !event.isTrusted)) return;
      if (event.key === 'Escape') {
        event.preventDefault(); event.stopPropagation();
        const origin = findingPeople && startMessage;
        setSearch(false);
        if (origin && !origin.closest('[hidden]')) {
          if (openedSidebar) document.getElementById('show-sidebar')?.click();
          origin.focus();
        }
      }
      if (event.key === 'ArrowDown' || event.key === 'Enter') {
        const row = [...results.querySelectorAll('.line')].find(el => el.getClientRects().length && !el.classList.contains('offline'));
        const first = row?.querySelector('slot')?.assignedElements()[0]?.querySelector('.chat-item') || row?.querySelector('.entry');
        if (!first) return;
        event.preventDefault();
        if (event.key === 'ArrowDown') first.focus();
        else { const activate = openMatch.get(row); setSearch(false); activate(); }
      }
    };
    document.addEventListener('keydown', event => {
      if (event.key.toLowerCase() !== 'k' || !(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey ||
          event.defaultPrevented || (isolated && !event.isTrusted) || document.querySelector('dialog[open]')) return;
      event.preventDefault();
      const filter = document.getElementById('settings-filter');
      if (filter?.getClientRects().length) { filter.select(); filter.focus(); return; }
      setSearch(true);
    });
    let accountAction, published;
    function accountActions() {
      const form = document.getElementById('signout');
      const menu = document.getElementById('account-menu');
      if (!menu || !form) return;
      const useForm = !form.hidden;
      const title = signedOut ? 'Sign in with ORCID' : 'Sign out';
      const action = useForm ? () => form.requestSubmit() : signedOut ? signIn : signOut;
      if (!action || accountAction === title) return;
      accountAction = title;
      for (const el of document.querySelectorAll('[data-account-action]')) el.remove();
      const item = press(title,() => { menu.hidePopover(); action(); },'sidebar-item');
      item.dataset.accountAction = ''; item.setAttribute('role','menuitem'); menu.append(item);
      if (!useForm) {
        const control = press(title,action,'control');
        control.dataset.accountAction = ''; form.after(control);
      }
    }
    function picker(current) {
      const key = JSON.stringify([active,signedOut,owned.map(h => [h.route,h.name,h.online]),entries.map(e => [e.key,e.name,e.host,e.ownerName,e.native,e.hostFolders,e.isolated,e.device,e.online,e.canCreate,e.chatOnly])]);
      if (choices === key) return;
      choices = key;
      const select = node('select');
      select.setAttribute('aria-label','Choose host');
      const machines = new Map();
      for (const e of entries) {
        if (e.chatOnly) continue;
        const id = machine(e), prior = machines.get(id);
        if (!prior || e === current || (prior !== current && (e.native || e.key === 'private'))) machines.set(id,e);
      }
      for (const e of machines.values()) {
        const option = new Option(e.host + (offline(e) ? ' · Offline' : ''),e.key);
        option.disabled = offline(e);
        select.append(option);
      }
      for (const host of owned.filter(h => !entries.some(e => e.route === h.route))) {
        const option = new Option(host.name + (host.online ? '' : ' · Offline'),host.route);
        option.disabled = !host.online;
        select.append(option);
      }
      if (signedOut && signIn) select.append(new Option('Sign in with ORCID…','signin'));
      if (join) select.append(new Option('Join via link…','join'));
      if (manage) {
        const option = node('option','Manage hosts…'); option.value = 'directory'; select.append(option);
      }
      select.value = current.key;
      select.onchange = event => {
        const next = select.value; select.value = current.key;
        if (isolated && !event.isTrusted) return;
        if (next === 'signin' && signIn) signIn();
        else if (next === 'join' && join) join();
        else if (manage && next === 'directory') manage();
        else if (owned.some(h => h.route === next)) openHost?.(next);
        else if (next !== current.key && entries.some(e => e.key === next && !offline(e))) open(next,'new');
      };
      const label = node('label'); label.title = [current.name,current.ownerName].filter(Boolean).join(' · ');
      const local = current.device || current.key === 'private';
      const marker = local ? icon('computer') : icon('globe',hostColors(entries)(current));
      label.append(marker,node('span',current.host,'value'),select);
      for (const caption of document.querySelectorAll('.workspace-caption .glyph')) caption.style.color = marker.style.color;
      chooser.replaceChildren(label);
      if (!environment) return;
      const places = entries.filter(e => !e.chatOnly && machine(e) === machine(current));
      const localCreation = local && hosting;
      const canCreate = localCreation || current.canCreate;
      const choose = action => {
        folderHost.closest('dialog')?.close();
        action();
      };
      const rows = [], folders = node('section',undefined,'places');
      folders.append(node('h3','Isolated folders'));
      for (const entry of places) {
        if (entry === current && (entry.native || !document.getElementById('project-location')?.hidden)) continue;
        const location = entry.hostFolders ? 'Host folders · Only you' : entry.isolated ? 'Isolated folder'
          : entry.native ? 'Host folders' : entry.place;
        const row = press(location, () => {
          if (entry !== current && !offline(entry)) choose(() => open(entry.key,'new'));
        },'place');
        row.prepend(icon(hostFolders(entry) ? 'folder' : 'locked-folder'));
        row.dataset.place = '';
        if (entry === current) { row.setAttribute('aria-current','true'); row.disabled = true; }
        if (offline(entry)) row.disabled = true;
        if (hostFolders(entry)) rows.push(row);
        else folders.append(row);
      }
      if (canCreate) folders.append(press('New isolated folder…', () => choose(localCreation
        ? create : () => document.getElementById('draft-new-workspace')?.click()), 'place create'));
      if (folders.childElementCount > 1) rows.push(folders);
      folderHost.hidden = !rows.length;
      environment.replaceChildren(...rows);
      filterPlaces();
    }
    function workspaceSettings(current) {
      if (!settings) return;
      const key = JSON.stringify([active,signedOut,owned,entries.map(e => [e.key,e.name,e.host,e.ownerName,e.hostFolders,e.isolated,e.native,e.device,e.sharing,e.chatOnly,e.online,e.archivedChats]),archived.map(e => e.key)]);
      if (settingsKey === key) return;
      settingsKey = key;
      const parts = [], actions = node('div',undefined,'workspace-actions');
      if (hosting) actions.append(press('Manage hosting',hosting,'control primary'));
      if (join) actions.append(press('Join via link',join,'control'));
      if (create && (hosting || current.canCreate)) actions.append(press('New isolated folder',create,'control'));
      if (actions.childElementCount) parts.push(actions);
      const otherHosts = owned.filter(h => !entries.some(e => e.route === h.route));
      const wrap = node('div',undefined,'hosts'), table = node('table');
      table.setAttribute('aria-label','Hosts');
      const header = table.createTHead().insertRow(), body = table.createTBody();
      for (const title of ['Host','Location','Owner','Status',...(archive ? ['Actions'] : [])]) {
        const th = node('th',title,title === 'Actions' ? 'actions' : '');
        th.scope = 'col';
        header.append(th);
      }
      const color = hostColors([...entries,...otherHosts]);
      function addHost(e, linked) {
        const row = body.insertRow();
        const local = e.device || e.key === 'private';
        const down = linked ? offline(e) : !e.online;
        const button = press(linked ? e.host : e.name,() => linked ? open(e.key,'workspace') : openHost?.(e.route));
        button.prepend(local ? icon('computer') : icon('globe',color(e)));
        button.disabled = down;
        if (linked) button.setAttribute('aria-label',[e.host,e.place].filter(Boolean).join(' · '));
        row.insertCell().append(button);
        const place = row.insertCell();
        place.textContent = !linked ? '—' : e.chatOnly ? 'Invited chats' : e.hostFolders ? 'Host folders' : e.isolated ? 'Isolated folder'
          : e.native ? 'Private' : e.place;
        if (linked && !e.chatOnly) {
          const native = hostFolders(e);
          place.prepend(icon(native ? 'folder' : 'locked-folder'));
          place.title = native ? 'Private host folders' : 'Isolated folder · Chats here share files';
        }
        if (e.device && typeof e.sharing === 'boolean') place.append(node('small',e.sharing ? 'Shared via OpenSci' : 'Sharing off'));
        row.insertCell().textContent = linked ? e.ownerName || '—' : 'You';
        const status = row.insertCell();
        status.textContent = down ? 'Offline' : e === current ? 'Current' : 'Online';
        if (!down) status.className = 'online';
        if (archive) {
          const cell = row.insertCell();
          cell.className = 'actions';
          if (!linked) return;
          const [label,mode] = e.archivedChats?.length ? ['Restore chats','restore']
            : e === current || e.native ? ['Archive chats','chats'] : ['Archive','hide'];
          cell.append(press(label,() => archive(e.key,mode)));
        }
      }
      for (const e of entries) addHost(e,true);
      for (const host of otherHosts) addHost(host,false);
      wrap.append(table);
      if (body.rows.length) parts.push(wrap);
      else if (current === account && !signedOut) {
        const hint = node('p','No hosts connected. You can message people without a host.','section-hint');
        parts.push(hint);
        if (!hosting) {
          const link = node('a','Connect a host','home-link');
          link.href = '/connect/account';
          parts.push(link);
        }
      }
      if (signedOut && signIn) {
        const row = node('div',undefined,'setting');
        row.append(node('span','Find hosts linked to your OpenSci account.'),press('Sign in with ORCID',signIn,'control'));
        parts.push(row);
      }
      if (archived.length && archive) {
        parts.push(node('h3','Archived'));
        for (const e of archived) {
          const line = node('div',undefined,'setting');
          line.append(node('span',e.name),press('Restore',() => archive(e.key,'restore'),'control'));
          parts.push(line);
        }
      }
      settings.replaceChildren(...parts);
    }
    const itemKey = item => JSON.stringify([item.kind,item.id]);
    function ownership(e) {
      return e.ownerName === 'You' || e.key === 'private' ? 'Hosted by you' : e.ownerName ? 'Hosted by '+e.ownerName : '';
    }
    function render() {
      const current = active === 'account' ? account : entries.find(e => e.key === active);
      if (!current || document.getElementById('app')?.hidden) return;
      // A successful rename reaches both the browser and the isolated Mac
      // directory through the current folder label, before the next host read.
      const name = folderName?.textContent;
      if (name && !current.native && name !== current.place) {
        current.name = current.name === current.place || current.host === name ? name : current.host + ' · ' + name;
        current.place = name;
      }
      if (chooser && current !== account) picker(current);
      workspaceSettings(current);
      const rows = new Map([...chats.children].filter(el => el.dataset.id).map(el => [el.dataset.id,el]));
      const peers = new Map([...(contacts?.children || [])].map(el => [el.dataset.peer,el]));
      const local = [...rows].map(([id,row]) => ({kind:'chat',id,...(row.dataset.accountTask ? {accountTask:true} : {}),humanCount:Number(row.dataset.humanCount)||1,agentCount:Number(row.dataset.agentCount)||1,...(row.dataset.peopleOnly ? {peopleOnly:true} : {}),title:row.querySelector('.chat-item').textContent,
        folder:row.dataset.folder || '',updated:Number(row.dataset.updated) || 0}));
      if (publish && current !== account) {
        const json = JSON.stringify(local);
        if (json !== published) { published = json; publish(local); }
      }
      for (const [id,el] of peers) local.push({kind:'dm',id,self:el.hasAttribute('data-self'),title:el.querySelector('span:last-child')?.textContent || el.textContent,updated:Number(el.dataset.updated) || 0});
      const byId = new Map(local.map(item => [itemKey(item),item]));
      const selectedPeer = [...peers].find(([,el]) => el.hasAttribute('aria-current'));
      const selectedChat = [...rows].find(([,el]) => el.querySelector('[aria-current]'));
      const selected = current === account ? ['account',chats.dataset.activeRoom || location.hash.slice(1)] : selectedPeer ? ['dm',selectedPeer[0]] : selectedChat ? ['chat',selectedChat[0]] : null;
      const visible = (isolated || !document.hidden) && (!location.hash || location.hash.startsWith('#dm/'));
      const visit = selected && byId.get(JSON.stringify(selected)), token = visit && JSON.stringify([active,...selected]);
      if (visible && visit && !visit.accountTask && token !== lastVisit) {
        current.recent = [{kind:visit.kind,id:visit.id,title:visit.title,opened:Date.now()},
          ...(current.recent || []).filter(x => itemKey(x) !== itemKey(visit))].slice(0,40);
        remember?.(active,current.recent);
      }
      if (visible) lastVisit = token;
      const words = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
      // A folder is an authorized route to a person, never the identity of
      // the conversation. Choose one route before filtering or grouping.
      const people = new Map(), conversations = [];
      for (const e of entries) {
        const hidden = new Set(e.archivedChats || []);
        const activity = e === current ? new Map((e.catalog || []).map(x => [itemKey(x),x.updated])) : null;
        for (const item of (e === current ? local : e.catalog || e.recent || [])) {
          if (item.kind === 'chat' && hidden.has(item.id)) continue;
          if (item.accountTask && !words.length && visit !== item) continue;
          const date = Math.max(item.updated || 0,activity?.get(itemKey(item)) || 0);
          const unread = e === current && (item.kind === 'dm' ? peers.get(item.id) : rows.get(item.id)?.querySelector('.chat-item'))?.hasAttribute('data-unread');
          const row = {...item,e,date,unread};
          if (item.kind !== 'dm') { conversations.push(row); continue; }
          if (e.chatOnly || e.hostFolders) continue;
          const key = JSON.stringify([machine(e),item.id]);
          const prior = people.get(key);
          const prefer = !prior || (offline(prior.e) !== offline(e) ? !offline(e)
            : prior.e === current || e === current ? e === current : e.key < prior.e.key);
          const chosen = prefer ? row : prior;
          chosen.date = Math.max(prior?.date || 0,date);
          chosen.unread ||= prior?.unread || unread;
          people.set(key,chosen);
        }
      }
      for (const item of account?.catalog || []) {
        if (!item.id || !item.title) continue;
        conversations.push({...item,kind:'account',peopleOnly:!item.agentCount,e:account,date:item.updated || 0});
      }
      if (startMessage) startMessage.hidden = !people.size && (!messages || (signedOut && !signIn));
      const items = (findingPeople && current === account ? conversations.filter(i => i.kind === 'account')
        : [...(findingPeople ? [] : conversations), ...people.values()]).filter(item => {
        const dm = item.kind === 'dm';
        if (dm && !item.date) {
          // Offer account messaging for a new conversation. Retain explicit
          // host histories and local-only identities on independent servers.
          if (!findingPeople && !words.length) return false;
          if (messages && account && !signedOut &&
              (item.self || /^\d{4}-\d{4}-\d{4}-\d{3}[\dX]$/.test(item.id))) return false;
        }
        const fields = [item.title, item.accountTask && 'agent task' || '', item.e.host, item.e.ownerName, dm ? item.id : item.e.name];
        return words.every(word => fields.join(' ').toLocaleLowerCase().includes(word));
      });
      items.sort((a,b) => b.date-a.date || a.title.localeCompare(b.title) || a.e.key.localeCompare(b.e.key) || a.id.localeCompare(b.id));
      for (const item of local.filter(i => i.kind === 'chat')) {
        const button = rows.get(item.id).querySelector('.chat-item');
        button.removeAttribute('title');
        button.setAttribute('aria-description',[button.hasAttribute('data-unread') && 'Unread messages',item.peopleOnly ? 'People only' : 'AI agent',current.name,ownership(current),item.folder].filter(Boolean).join(' · '));
      }
      const signatureNext = JSON.stringify([active,grouped,findingPeople,words,owned,items.map(i => [i.e.key,i.e.name,i.e.ownerName,offline(i.e),i.kind,i.id,i.title,i.peopleOnly,i.humanCount,i.agentCount,i.folder,i.date,i.unread])]);
      // A new selection should not rebuild the list or move focus.
      const selection = selected && JSON.stringify(selected);
      if (signature === signatureNext) return highlight(localRows.get(selection));
      localRows.clear();
      dismissPreview();
      signature = signatureNext;
      const colorOf = hostColors(entries);
      group.setAttribute('aria-pressed',String(grouped));
      heading.textContent = findingPeople ? 'Message someone' : grouped ? 'By host' : 'Recent chats';
      const caption = e => entries.some(other => other.key !== e.key && other.name === e.name)
        ? [e.name,e.device ? 'This computer' : e.ownerName,e.route?.match(/\/connect\/([a-f0-9]{8})/)?.[1]].filter(Boolean).join(' · ') : e.name;
      const focused = list.getRootNode().activeElement?.closest('.line')?.dataset.key;
      function itemNode({e,kind,id,title,self,peopleOnly,humanCount=1,agentCount=1,folder,date,unread}) {
        const unavailable = offline(e);
        const wrap = node('div',undefined,'line'), description = (kind === 'dm' ? e.host : caption(e)) + (unavailable ? ' · Offline' : '');
        if ((kind === 'chat' || (kind === 'account' && (humanCount > 2 || agentCount))) && (humanCount > 1 || !peopleOnly)) {
          const counts = node('span',undefined,'counts');
          if (humanCount > 1) counts.append(icon('members'), String(humanCount));
          if (!peopleOnly) {
            counts.append(icon('robot'));
            if (humanCount > 1 || agentCount > 1) counts.append(String(agentCount));
          }
          counts.setAttribute('aria-hidden','true');
          counts.onclick = event => { if (!isolated || event.isTrusted) openMatch.get(wrap)?.(); };
          wrap.append(counts);
        }
        wrap.classList.toggle('offline',unavailable);
        wrap.dataset.key = JSON.stringify([e.key,kind,id]);
        if (e === current) localRows.set(JSON.stringify([kind,id]),wrap);
        const saved = (kind === 'dm' || kind === 'account') && self;
        const label = kind === 'dm' && !saved ? 'Direct message with '+title : title;
        const color = colorOf(e);
        wrap.dataset.label = label+' — '+description;
        const show = () => showPreview(wrap,label,folder,[description,ownership(e)].filter(Boolean).join(' · '),color,date);
        wrap.onpointerenter = event => { if (event.pointerType !== 'touch') show(); };
        wrap.onpointerleave = dismissPreview;
        wrap.addEventListener('focusin',event => { if (event.target.matches(':focus-visible')) show(); });
        wrap.addEventListener('focusout',dismissPreview);
        if (e === current && kind === 'chat' && !unavailable) {
          const slot = node('slot'); slot.name = 'chat-'+id;
          openMatch.set(wrap,() => rows.get(id)?.querySelector('.chat-item')?.click());
          wrap.append(slot);
        } else {
          const activate = () => {
            if (findingPeople) setSearch(false);
            if (kind === 'account') return messages?.(id);
            if (e === current) [...contacts.children].find(button => button.dataset.peer === id)?.click();
            else open(e.key,kind,id);
          };
          const button = press('',activate,'entry');
          button.disabled = unavailable;
          openMatch.set(wrap,() => { if (!unavailable) activate(); });
          button.setAttribute('aria-label',label+' · '+description);
          if (saved) {
            const avatar = node('span',undefined,'person'); avatar.append(icon('bookmark')); button.append(avatar);
          } else if (kind === 'dm' || (kind === 'account' && humanCount <= 2 && !agentCount)) {
            const initials = title.replace(/ \(you\)$/,'').trim().split(/\s+/u);
            const avatar = node('span',[...initials[0]][0] + (initials.length > 1 ? [...initials.at(-1)][0] : ''),'person');
            avatar.setAttribute('aria-hidden','true'); button.append(avatar);
          }
          button.append(node('span',title,'name'));
          if (unread) button.dataset.unread = '';
          button.setAttribute('aria-description',[ownership(e),kind === 'chat' && (peopleOnly ? 'People only' : 'AI agent'),unread && 'Unread messages',folder].filter(Boolean).join(' · '));
          wrap.append(button);
        }
        if (kind === 'account') return wrap;
        const globe = icon('globe',color);
        if (!e.device && e.ownerName && e.ownerName !== 'You') {
          // Preserve the host colour and distinguish someone else's host at a glance.
          globe.classList.add('shared-host');
          globe.innerHTML += '<g fill="currentColor" stroke="var(--paper,Canvas)" stroke-width="1.5"><circle cx="18" cy="13" r="3.7"/><path d="M11.5 23a6.5 6 0 0 1 13 0Z"/></g>';
        }
        globe.addEventListener('click',event => { if (!isolated || event.isTrusted) openMatch.get(wrap)(); });
        wrap.append(globe);
        return wrap;
      }
      const sections = [];
      if ((findingPeople && current !== account) || (!findingPeople && grouped && !words.length)) {
        const hosts = new Map();
        for (const item of items) {
          const key = machine(item.e);
          if (!hosts.has(key)) {
            const section = node('section',undefined,'host-section');
            section.append(node('h3',item.e.host,'host-title'));
            hosts.set(key,section);
            sections.push(section);
          }
          hosts.get(key).append(itemNode(item));
        }
      } else sections.push(...items.map(itemNode));
      if (!sections.length) {
        const empty = node('p',findingPeople ? 'No matching people' : words.length ? 'No matching chats' : 'No chats yet','empty');
        empty.setAttribute('role','status'); sections.push(empty);
      }
      results.replaceChildren(...sections);
      highlight(localRows.get(selection));
      if (focused) [...results.querySelectorAll('.line')].find(row => row.dataset.key === focused)?.querySelector('.entry')?.focus({preventScroll:true});
    }
    // The account page can request this same search in the Mac's isolated
    // world. Opening a row still requires the existing trusted user gesture.
    function syncSearch() {
      if (active !== 'account') return;
      const requested = chats.hasAttribute('data-find-people');
      if (requested === findingPeople) return;
      if (!requested) return setSearch(false);
      search.value = '';
      setSearch(true,true);
    }
    new MutationObserver(syncSearch).observe(chats,{attributes:true,attributeFilter:['data-find-people']});
    chats.addEventListener('click',event => {
      if (findingPeople && event.target.closest?.('[slot=contact-actions] button')) setSearch(false);
    },true);
    const observer = new MutationObserver(render);
    if (folderName) observer.observe(folderName,{childList:true});
    observer.observe(chats,{childList:true,subtree:true,attributes:true,attributeFilter:['data-unread','aria-current','data-updated','data-active-room']});
    if (contacts) observer.observe(contacts,{childList:true,subtree:true,attributes:true,attributeFilter:['data-unread','aria-current','data-updated']});
    const app = document.getElementById('app');
    if (app) observer.observe(app,{attributes:true,attributeFilter:['hidden']});
    document.addEventListener('visibilitychange',render);
    window.addEventListener('hashchange',render);
    // Older hosts still write "Personal" on each refresh of the participant list.
    const labels = isolated ? ['chat-workspace-label','dm-workspace-label','account-menu-workspace','account-space']
      .map(id => document.getElementById(id)).filter(Boolean) : [];
    let hostLabel;
    function showHostName() {
      if (!hostLabel || hostLabel === 'Personal') return;
      for (const label of labels) if (label.textContent === 'Personal') label.textContent = hostLabel;
    }
    const labelObserver = new MutationObserver(showHostName);
    for (const label of labels) labelObserver.observe(label,{childList:true});
    return (next,key,hosts = [],needsSignIn = false) => {
      active = key; owned = hosts; signedOut = needsSignIn;
      // Account conversations have no host. Keep them out of every host
      // picker and never cache their roster or titles as hosted recents.
      account = next.find(e => e.key === 'account');
      if (account) account = {...account, name:'OpenSci', host:'OpenSci'};
      const all = next.filter(e => e.key !== 'account').map(e => {
        const known = owned.find(h => h.route === e.route);
        const native = Boolean(e.native || e.key === 'private' || e.name === 'Personal' || (e.native == null && known?.name === e.name));
        const host = e.device || e.key === 'private' ? 'This Mac' : known?.name || e.hostName ||
          (native && e.name !== 'Personal' ? e.name : 'Host ' + (e.route?.match(/\/connect\/([a-f0-9]{8})/)?.[1] || location.hostname));
        const name = native ? host : (known || e.device || e.hostName) && host !== e.name ? host + ' · ' + e.name : e.name;
        return {...e,native,host,name,place:e.name};
      });
      archived = all.filter(e => e.archived && e.key !== active);
      entries = all.filter(e => !e.archived || e.key === active);
      const current = entries.find(e => e.key === active);
      hostLabel = next.find(e => e.key === active)?.name === 'Personal' ? current?.name : null;
      showHostName();
      accountActions();
      syncSearch();
      render();
    };
  };
})();
