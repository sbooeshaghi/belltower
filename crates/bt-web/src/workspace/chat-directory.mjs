// Also bundled verbatim into the desktop's isolated WebKit content world.
// Slots preserve the host's real chat buttons, unread markers and action menus.
(() => {
  const css = `
    :host{display:block;min-width:0;color:var(--ink,#292b28);font:inherit}
    :host([hidden]),[hidden]{display:none!important}
    button,select{font:inherit;color:inherit;cursor:pointer}
    button{border:0;background:transparent;text-align:left}
    button:focus-visible,select:focus-visible,summary:focus-visible{outline:2px solid #528575;outline-offset:-2px}
    .head{display:flex;align-items:center;justify-content:space-between;padding:0 6px 4px;color:var(--muted,#676a65);font-size:12px;font-weight:600}
    .head>span{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    input{box-sizing:border-box;width:100%;margin:2px 0 6px;padding:6px 8px;color:inherit;background:var(--paper,Canvas);border:1px solid var(--line,#d5d9d2);border-radius:6px;font:inherit}
    .empty{margin:8px;color:var(--muted,#676a65);font-size:12px}
    .group{width:25px;height:25px;border-radius:5px;display:grid;place-items:center;color:inherit}
    .group:hover,.group[aria-pressed=true]{background:var(--tint,#e9ebe7);color:var(--ink,#292b28)}
    .group svg{width:15px;height:15px;fill:none;stroke:currentColor;stroke-width:1.5;stroke-linecap:round}
    .line{position:relative;min-width:0;border-radius:7px;padding-right:23px}
    .line:hover,.line.current{background:var(--tint,#e9ebe7)}
    .line>.globe{position:absolute;right:7px;top:8px;cursor:pointer}
    .globe,.folder{width:15px;height:15px;flex:none;fill:none;stroke:currentColor;stroke-width:1.55;stroke-linecap:round;stroke-linejoin:round}
    .preview{position:fixed;inset:auto;margin:0;box-sizing:border-box;width:min(304px,calc(100vw - 16px));padding:10px 12px;
      border:1px solid var(--line,#dededb);border-radius:13px;background:var(--paper,Canvas);color:var(--ink,CanvasText);
      box-shadow:0 5px 20px #0001,0 1px 3px #00000008;font:inherit;font-size:13px;line-height:19px;pointer-events:none;z-index:100}
    .preview>div{display:flex;align-items:center;gap:8px;min-width:0}
    .preview>div+div{margin-top:5px;color:var(--muted,#60625e)}
    .preview span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    .preview .caption{font-weight:550;display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;white-space:normal;overflow-wrap:anywhere}
    .preview time{margin-left:auto;color:var(--muted,#60625e);font-size:12px;align-self:flex-start;flex:none}
    .entry{display:flex;align-items:center;gap:8px;width:100%;min-height:30px;padding:5px 8px;border-radius:6px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    .entry:hover,summary:hover{background:var(--tint,#e9ebe7)}
    .origin{display:block;margin:-3px 18px 2px 8px;padding-bottom:3px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:11px;color:var(--muted,#676a65);cursor:pointer}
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
    button.setting:hover{color:var(--brand,#295242)}
    .setting span:first-child{min-width:0;overflow-wrap:anywhere}
    .setting small{display:block;font-size:12px;color:var(--muted,#666);margin-top:2px}
    .setting .detail{color:var(--muted,#666);text-align:end;font-size:12px}
    .setting button,.setting .detail{flex:none}
    summary{cursor:pointer;padding:5px 6px;font-size:12px;color:var(--muted,#5e625e);font-weight:600}
    details{margin-bottom:4px}
    label{display:flex;align-items:center;gap:6px;position:relative;min-width:0;cursor:pointer;border-radius:6px;padding:5px 8px}
    label:hover{background:var(--tint,#e9ebe7)}
    label:focus-within{outline:2px solid var(--brand,#487360);outline-offset:-2px}
    .symbol{font-size:16px;color:var(--muted,#666a66);line-height:1.2}
    .value::after{content:'⌄';margin-left:5px;color:var(--muted,#686864);font-size:11px}
    .value{display:block;font-size:13px;font-weight:450;line-height:1.5;overflow:hidden;white-space:nowrap;text-overflow:ellipsis}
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
    svg.innerHTML = kind === 'globe'
      ? '<circle cx="12" cy="12" r="9.5"/><ellipse cx="12" cy="12" rx="4" ry="9.5"/><path d="M2.5 12h19"/>'
      : '<path d="M2.5 7V6a2 2 0 0 1 2-2h5l2.5 3h7.5a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2V7h19"/>';
    return svg;
  }
  const machine = entry => entry.device ? 'local' : entry.route?.match(/\/connect\/([a-f0-9]{64})/)?.[1] || entry.route || entry.key;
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
  window.mountDesktopDirectory = (send, isolated) => window.mountChatDirectory({
    isolated,
    openHost:value => send({action:'ownedHost',value}),
    open:(value,kind,id) => kind === 'workspace' ? send({action:'switch',value})
      : send({action:'conversation',value,kind,id:id || ''}),
    remember:isolated ? (value,items) => send({action:'recent',value,items}) : null,
    publish:isolated ? null : items => send({action:'privateCatalog',items}),
    manage:() => send({action:'directory'}), join:() => send({action:'joinPage'}),
    create:() => send({action:'newPage'}), hosting:() => send({action:'hosting'}),
    signIn:() => send({action:'signin'}), signOut:() => send({action:'signout'}),
  });
  window.mountChatDirectory = ({isolated = false, open, openHost, remember, publish, manage, join, create, hosting, signIn, signOut}) => {
    const chats = document.getElementById('chats'), contacts = document.getElementById('contacts');
    const destination = document.getElementById('draft-destination');
    if (!chats) return;
    const list = panel(chats,isolated), chooser = destination && panel(destination,isolated);
    const settingsHost = document.getElementById('workspace-directory');
    const settings = settingsHost && panel(settingsHost,isolated);
    const oldHeading = document.getElementById('chats-title');
    if (oldHeading) oldHeading.hidden = true;
    const expanded = new Map();
    let entries = [], owned = [], active, lastVisit, signature, choices, settingsKey, signedOut, grouped = false;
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
    search.type = 'search'; search.placeholder = 'Find a chat'; search.hidden = true;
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
    nav.append(heading,find,group); list.append(nav,search,results);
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
    function setSearch(open) {
      search.hidden = !open; find.setAttribute('aria-expanded',String(open));
      if (open) { search.focus(); search.select(); }
      else { search.value = ''; render(); find.focus(); }
    }
    search.oninput = () => render();
    search.onkeydown = event => {
      if (event.isComposing || (isolated && !event.isTrusted)) return;
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); setSearch(false); }
      if (event.key === 'ArrowDown' || event.key === 'Enter') {
        const row = [...results.querySelectorAll('.line')].find(el => el.getClientRects().length);
        const first = row?.querySelector('slot')?.assignedElements()[0]?.querySelector('.chat-item') || row?.querySelector('.entry');
        if (!first) return;
        event.preventDefault();
        if (event.key === 'ArrowDown') first.focus();
        else { const activate = openMatch.get(row); setSearch(false); activate(); }
      }
    };
    document.addEventListener('keydown', event => {
      if (event.key.toLowerCase() !== 'k' || !(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey ||
          event.defaultPrevented || (isolated && !event.isTrusted) || document.querySelector('dialog[open]') ||
          document.getElementById('settings-page')?.hidden === false) return;
      event.preventDefault();
      if (document.getElementById('sidebar')?.hidden) document.getElementById('show-sidebar')?.click();
      if (document.getElementById('notification-list')?.hidden === false) document.getElementById('back-chats')?.click();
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
      const key = JSON.stringify([active,signedOut,owned,entries.map(e => [e.key,e.name,e.ownerName,e.device])]);
      if (choices === key) return;
      choices = key;
      const select = node('select');
      select.setAttribute('aria-label','Choose host');
      for (const e of entries) {
        const offline = owned.some(h => h.route === e.route && !h.online);
        const option = new Option(e.name + (offline ? ' · Offline' : ''),e.key);
        option.disabled = offline;
        select.append(option);
      }
      for (const host of owned.filter(h => !entries.some(e => e.route === h.route))) {
        const option = new Option(host.name + (host.online ? '' : ' · Offline'),host.route);
        option.disabled = !host.online;
        select.append(option);
      }
      if (signedOut && signIn) select.append(new Option('Sign in with ORCID…','signin'));
      for (const [value,title,handler] of [['join','Join via link…',join],['create','New container…',create]]) {
        if (handler) select.append(new Option(title,value));
      }
      if (manage) {
        const option = node('option','Manage hosts…'); option.value = 'directory'; select.append(option);
      }
      select.value = current.key;
      select.onchange = event => {
        const next = select.value; select.value = current.key;
        if (isolated && !event.isTrusted) return;
        if (next === 'signin' && signIn) signIn();
        else if (next === 'join' && join) join();
        else if (next === 'create' && create) create();
        else if (manage && next === 'directory') manage();
        else if (owned.some(h => h.route === next)) openHost?.(next);
        else if (next !== current.key) open(next,'new');
      };
      const label = node('label'); label.title = [current.name,current.ownerName].filter(Boolean).join(' · ');
      label.append(node('span','▱','symbol'),node('span',current.name,'value'),select);
      chooser.replaceChildren(label);
    }
    function workspaceSettings(current) {
      if (!settings) return;
      const key = JSON.stringify([active,signedOut,owned,entries.map(e => [e.key,e.name,e.ownerName,e.device,e.sharing])]);
      if (settingsKey === key) return;
      settingsKey = key;
      const parts = [], actions = node('div',undefined,'workspace-actions');
      if (hosting) actions.append(press('Manage hosting',hosting,'control primary'));
      if (join) actions.append(press('Join via link',join,'control'));
      if (create) actions.append(press('New container',create,'control'));
      if (actions.childElementCount) parts.push(actions);
      for (const [local, title] of [[true,hosting ? 'On this Mac' : 'On this computer'],[false,'Connected hosts']]) {
        const spaces = entries.filter(entry => Boolean(entry.device) === local);
        if (!spaces.length) continue;
        parts.push(node('h3',title));
        for (const e of spaces) {
          const row = press('',() => open(e.key,'workspace'),'setting');
          const name = node('span',e.name);
          if (e.device && typeof e.sharing === 'boolean') name.append(node('small',e.sharing ? 'Shared via OpenSci' : 'Sharing off'));
          const offline = owned.some(h => h.route === e.route && !h.online);
          row.disabled = offline;
          const detail = [e.ownerName && 'Owner · '+e.ownerName, offline ? 'Offline' : e === current && 'Current'].filter(Boolean).join(' · ');
          row.append(name,node('span',detail,'detail')); parts.push(row);
        }
      }
      const otherHosts = owned.filter(h => !entries.some(e => e.route === h.route));
      if (otherHosts.length || (signedOut && signIn)) parts.push(node('h3','Remote hosts'));
      for (const host of otherHosts) {
        const row = press('',() => openHost?.(host.route),'setting');
        row.append(node('span',host.name),node('span',host.online ? 'Online' : 'Offline','detail'));
        row.disabled = !host.online; parts.push(row);
      }
      if (signedOut && signIn) {
        const row = node('div',undefined,'setting');
        row.append(node('span','Find hosts linked to your OpenSci account.'),press('Sign in with ORCID',signIn,'control'));
        parts.push(row);
      }
      settings.replaceChildren(...parts);
    }
    const itemKey = item => JSON.stringify([item.kind,item.id]);
    function render() {
      const current = entries.find(e => e.key === active);
      if (!current || document.getElementById('app')?.hidden) return;
      if (chooser) picker(current);
      workspaceSettings(current);
      const rows = new Map([...chats.children].filter(el => el.dataset.id).map(el => [el.dataset.id,el]));
      const peers = new Map([...(contacts?.children || [])].map(el => [el.dataset.peer,el]));
      const local = [...rows].map(([id,row]) => ({kind:'chat',id,title:row.querySelector('.chat-item').textContent,
        folder:row.dataset.folder || '',updated:Number(row.dataset.updated) || 0}));
      if (publish) {
        const json = JSON.stringify(local);
        if (json !== published) { published = json; publish(local); }
      }
      for (const [id,el] of peers) local.push({kind:'dm',id,title:el.querySelector('span:last-child')?.textContent || el.textContent,updated:Number(el.dataset.updated) || 0});
      const byId = new Map(local.map(item => [itemKey(item),item]));
      const selectedPeer = [...peers].find(([,el]) => el.hasAttribute('aria-current'));
      const selectedChat = [...rows].find(([,el]) => el.querySelector('[aria-current]'));
      const selected = selectedPeer ? ['dm',selectedPeer[0]] : selectedChat ? ['chat',selectedChat[0]] : null;
      const visible = (isolated || !document.hidden) && (!location.hash || location.hash.startsWith('#dm/'));
      const visit = selected && byId.get(JSON.stringify(selected)), token = visit && JSON.stringify([active,...selected]);
      if (visible && visit && token !== lastVisit) {
        current.recent = [{kind:visit.kind,id:visit.id,title:visit.title,opened:Date.now()},
          ...(current.recent || []).filter(x => itemKey(x) !== itemKey(visit))].slice(0,40);
        remember?.(active,current.recent);
      }
      if (visible) lastVisit = token;
      const words = search.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
      const matches = [];
      for (const e of entries) {
        const activity = e === current ? new Map((e.catalog || []).map(x => [itemKey(x),x.updated])) : null;
        for (const item of (e === current ? local : e.catalog || e.recent || [])) {
          const key = itemKey(item);
          const date = Math.max(item.updated || 0,activity?.get(key) || 0);
          const unread = e === current && (item.kind === 'dm' ? peers.get(item.id) : rows.get(item.id)?.querySelector('.chat-item'))?.hasAttribute('data-unread');
          if (words.every(word => [item.title,e.name,e.ownerName].join(' ').toLowerCase().includes(word)))
            matches.push({...item,e,date,unread});
        }
      }
      // A person who belongs to several workspaces needs only one invitation to start a DM.
      // Existing conversations stay distinct. Grouping and search expose every eligible workspace.
      const people = new Map();
      for (const item of matches) {
        if (item.kind !== 'dm') continue;
        const key = JSON.stringify([item.e.route || '',item.id]);
        const prior = people.get(key);
        if (!prior || item.date > prior.date || (!prior.date && item.e.key < prior.e.key)) people.set(key,item);
      }
      const items = grouped || words.length ? matches : matches.filter(item => item.kind !== 'dm' || item.date ||
        people.get(JSON.stringify([item.e.route || '',item.id])) === item);
      items.sort((a,b) => b.date-a.date || a.title.localeCompare(b.title) || a.e.key.localeCompare(b.e.key) || a.id.localeCompare(b.id));
      for (const item of local.filter(i => i.kind === 'chat')) {
        const button = rows.get(item.id).querySelector('.chat-item');
        button.removeAttribute('title');
        button.setAttribute('aria-description',[button.hasAttribute('data-unread') && 'Unread messages',current.name,item.folder].filter(Boolean).join(' · '));
      }
      const signatureNext = JSON.stringify([active,grouped,words,items.map(i => [i.e.key,i.e.name,i.e.ownerName,i.kind,i.id,i.title,i.folder,i.date,i.unread])]);
      // A new selection should not rebuild the list, move focus, or close a group.
      const selection = selected && JSON.stringify(selected);
      if (signature === signatureNext) return highlight(localRows.get(selection));
      localRows.clear();
      dismissPreview();
      signature = signatureNext;
      const colorOf = hostColors(entries);
      group.setAttribute('aria-pressed',String(grouped));
      heading.textContent = grouped ? 'By host' : 'Recent chats';
      const caption = e => entries.some(other => other.key !== e.key && other.name === e.name)
        ? [e.name,e.device ? 'This computer' : e.ownerName,e.route?.match(/\/connect\/([a-f0-9]{8})/)?.[1]].filter(Boolean).join(' · ') : e.name;
      const origins = new Map();
      for (const item of items) {
        const title = item.title.toLowerCase();
        if (!origins.has(title)) origins.set(title,new Set());
        origins.get(title).add(item.e.key);
      }
      const focused = list.getRootNode().activeElement?.closest('.line')?.dataset.key;
      function itemNode({e,kind,id,title,folder,date,unread}) {
        const wrap = node('div',undefined,'line'), description = caption(e);
        wrap.dataset.key = JSON.stringify([e.key,kind,id]);
        if (e === current) localRows.set(JSON.stringify([kind,id]),wrap);
        const label = kind === 'dm' ? 'Direct message with '+title : title;
        const color = colorOf(e);
        wrap.dataset.label = label+' — '+description;
        const show = () => showPreview(wrap,label,folder,description,color,date);
        wrap.onpointerenter = event => { if (event.pointerType !== 'touch') show(); };
        wrap.onpointerleave = dismissPreview;
        wrap.addEventListener('focusin',event => { if (event.target.matches(':focus-visible')) show(); });
        wrap.addEventListener('focusout',dismissPreview);
        if (e === current && kind === 'chat') {
          const slot = node('slot'); slot.name = 'chat-'+id;
          openMatch.set(wrap,() => slot.assignedElements()[0]?.querySelector('.chat-item')?.click());
          wrap.append(slot);
        } else {
          const activate = () => e === current
            ? [...contacts.children].find(el => el.dataset.peer === id)?.click() : open(e.key,kind,id);
          const button = press('',activate,'entry');
          openMatch.set(wrap,activate);
          button.setAttribute('aria-label',label+' · '+description);
          if (kind === 'dm') {
            const initials = title.replace(/ \(you\)$/,'').trim().split(/\s+/u);
            const avatar = node('span',[...initials[0]][0] + (initials.length > 1 ? [...initials.at(-1)][0] : ''),'person');
            avatar.setAttribute('aria-hidden','true'); button.append(avatar);
          }
          button.append(node('span',title,'name'));
          if (unread) button.dataset.unread = '';
          if (unread || folder) button.setAttribute('aria-description',[unread && 'Unread messages',folder].filter(Boolean).join(' · '));
          wrap.append(button);
        }
        const globe = icon('globe',color);
        globe.addEventListener('click',event => { if (!isolated || event.isTrusted) openMatch.get(wrap)(); });
        wrap.append(globe);
        if ((!grouped || words.length) && origins.get(title.toLowerCase()).size > 1) {
          const origin = node('span',description,'origin'); origin.setAttribute('aria-hidden','true');
          origin.onclick = event => { if (!isolated || event.isTrusted) openMatch.get(wrap)(); };
          wrap.append(origin);
        }
        return wrap;
      }
      const sections = grouped && !words.length ? entries.flatMap(e => {
        const groupItems = items.filter(item => item.e === e);
        if (!groupItems.length) return [];
        const details = node('details'), title = node('summary',caption(e));
        details.open = expanded.get(e.key) ?? true;
        details.ontoggle = () => { if (details.isConnected) expanded.set(e.key,details.open); };
        details.append(title,...groupItems.map(itemNode));
        return [details];
      }) : items.map(itemNode);
      if (!sections.length) {
        const empty = node('p',words.length ? 'No matching chats' : 'No chats yet','empty');
        empty.setAttribute('role','status'); sections.push(empty);
      }
      results.replaceChildren(...sections);
      highlight(localRows.get(selection));
      if (focused) [...results.querySelectorAll('.line')].find(row => row.dataset.key === focused)?.querySelector('.entry')?.focus({preventScroll:true});
    }
    const observer = new MutationObserver(render);
    observer.observe(chats,{childList:true,subtree:true,attributes:true,attributeFilter:['data-unread','aria-current','data-updated']});
    if (contacts) observer.observe(contacts,{childList:true,subtree:true,attributes:true,attributeFilter:['data-unread','aria-current','data-updated']});
    const app = document.getElementById('app');
    if (app) observer.observe(app,{attributes:true,attributeFilter:['hidden']});
    document.addEventListener('visibilitychange',render);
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
      entries = next.map(e => {
        if (e.key === 'private') return e;
        const host = owned.find(h => h.route === e.route);
        const native = e.name === 'Personal';
        const machine = host?.name || (e.device ? 'This Mac' : '');
        const name = native ? machine || 'Host ' + (e.route?.match(/\/connect\/([a-f0-9]{8})/)?.[1] || location.hostname)
          : machine && machine !== e.name ? machine + ' · ' + e.name : e.name;
        return {...e,name};
      });
      const current = entries.find(e => e.key === active);
      hostLabel = next.find(e => e.key === active)?.name === 'Personal' ? current?.name : null;
      showHostName();
      accountActions();
      render();
    };
  };
})();
