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
    .group{width:25px;height:25px;border-radius:5px;display:grid;place-items:center;color:inherit}
    .group:hover,.group[aria-pressed=true]{background:var(--tint,#e9ebe7);color:var(--ink,#292b28)}
    .group svg{width:15px;height:15px;fill:none;stroke:currentColor;stroke-width:1.5;stroke-linecap:round}
    .line{position:relative;min-width:0;border-radius:6px}
    .entry{display:block;width:100%;min-height:30px;padding:5px 27px 5px 8px;border-radius:6px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
    .entry:hover,summary:hover{background:var(--tint,#e9ebe7)}
    .dot{position:absolute;top:50%;right:9px;transform:translateY(-50%);width:7px;height:7px;border-radius:50%;background:var(--dot)}
    ::slotted(.chat-row){padding-right:21px}
    .dot{pointer-events:none}
    .line:has(.entry:focus-visible) .dot{outline:1px solid currentColor;outline-offset:2px}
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
  function panel(host, isolated) {
    const root = host.attachShadow({mode:isolated ? 'closed' : 'open'});
    const content = node('div');
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(css); root.adoptedStyleSheets = [sheet];
    root.append(content);
    return content;
  }
  window.mountChatDirectory = ({isolated = false, open, openHost, remember, manage, join, create}) => {
    const chats = document.getElementById('chats'), contacts = document.getElementById('contacts');
    const destination = document.getElementById('draft-destination');
    if (!chats || !destination) return;
    const list = panel(chats,isolated), chooser = panel(destination,isolated);
    const oldHeading = document.getElementById('chats-title');
    if (oldHeading) oldHeading.hidden = true;
    const expanded = new Map();
    let entries = [], owned = [], active, scope = '', lastVisit, signature, choices, grouped = false;
    try { grouped = localStorage.getItem('belltower.chats.grouped') === 'true'; } catch {}
    const press = (label, action, cls) => {
      const button = node('button',label,cls);
      button.type = 'button';
      button.onclick = event => { if (!isolated || event.isTrusted) action(); };
      return button;
    };
    function picker(current) {
      const key = JSON.stringify([active,owned,entries.map(e => [e.key,e.name,e.ownerName,e.device])]);
      if (choices === key) return;
      choices = key;
      const select = node('select');
      select.setAttribute('aria-label','Work in workspace');
      const hosts = [...new Set([...entries.map(e => e.device ? 'local' : e.route),...owned.filter(h => !entries.some(e => e.device && e.route === h.route)).map(h => h.route)])];
      const remotes = hosts.filter(key => key !== 'local');
      for (const host of hosts) {
        const machine = owned.find(h => h.route === host);
        const group = node('optgroup'); group.label = machine ? machine.name : host === 'local' ? 'This computer' : 'Connected host'+
          (remotes.length > 1 ? ' · '+host.match(/\/connect\/([a-f0-9]{8})/)?.[1] : '');
        for (const e of entries.filter(e => (e.device ? 'local' : e.route) === host)) {
          const option = node('option',e.name + (e.ownerName ? ' · '+e.ownerName : ''));
          option.value = e.key; option.disabled = machine?.online === false; group.append(option);
        }
        if (machine && (!group.children.length || !machine.online)) {
          const option = new Option(machine.online ? 'Open workspace' : 'Offline',host);
          option.disabled = !machine.online; group.append(option);
        }
        if (group.children.length) select.append(group);
      }
      for (const [value,title,handler] of [['join','Join via link…',join],['create','New workspace…',create]]) {
        if (handler) select.append(new Option(title,value));
      }
      if (manage) {
        const option = node('option','All workspaces…'); option.value = 'directory'; select.append(option);
      }
      select.value = current.key;
      select.onchange = event => {
        const next = select.value; select.value = current.key;
        if (isolated && !event.isTrusted) return;
        if (next === 'join' && join) join();
        else if (next === 'create' && create) create();
        else if (manage && next === 'directory') manage();
        else if (owned.some(h => h.route === next)) openHost?.(next);
        else if (next !== current.key) open(next,'new');
      };
      const label = node('label'); label.title = [current.name,current.ownerName].filter(Boolean).join(' · ');
      label.append(node('span','▱','symbol'),node('span',current.name,'value'),select);
      chooser.replaceChildren(label);
    }
    function render() {
      const current = entries.find(e => e.key === active);
      if (!current) return;
      picker(current);
      const rows = new Map([...chats.children].filter(el => el.dataset.id).map(el => [el.dataset.id,el]));
      const peers = new Map([...contacts.children].map(el => [el.dataset.peer,el]));
      const chatName = el => el.querySelector('.chat-item').textContent;
      const peerName = el => el.querySelector('span:last-child')?.textContent || el.textContent;
      const names = (kind,id) => kind === 'chat' ? rows.has(id) && chatName(rows.get(id)) : peers.has(id) && peerName(peers.get(id));
      for (const row of rows.values()) {
        const button = row.querySelector('.chat-item');
        const detail = [current.name,current.ownerName].filter(Boolean).join(' · ');
        button.setAttribute('aria-description',detail);
        button.title = button.textContent+' — '+detail;
      }
      const saved = current.recent || [];
      const recent = saved.flatMap(item => {
        const title = names(item.kind,item.id);
        return title ? [{...item,title}] : [];
      });
      const dm = [...peers].find(([,el]) => el.hasAttribute('aria-current'));
      const selected = [...rows].find(([,el]) => el.querySelector('[aria-current]'));
      const visit = dm ? {kind:'dm',id:dm[0]} : selected ? {kind:'chat',id:selected[0]} : null;
      // The desktop validates its selected web view. WebKit can mark that view hidden
      // while its window is behind another app or a workspace is coming into view.
      const visible = (isolated || !document.hidden) && (!location.hash || location.hash.startsWith('#dm/'));
      const token = visit && JSON.stringify([active,visit.kind,visit.id]);
      if (visible && visit && lastVisit !== token) {
        const prior = recent.findIndex(item => item.kind === visit.kind && item.id === visit.id);
        if (prior !== -1) recent.splice(prior,1);
        recent.unshift({...visit,title:names(visit.kind,visit.id),opened:Date.now()});
        recent.splice(40);
      }
      if (visible) lastVisit = token;
      if (JSON.stringify(recent) !== JSON.stringify(saved)) {
        current.recent = recent; remember(active,recent);
      }
      const key = JSON.stringify([grouped,scope,active,entries.map(e => [e.key,e.name,e.ownerName,e.device,e.recent]),[...rows.keys()]]);
      if (signature === key) return;
      signature = key;
      const nav = node('div',undefined,'head');
      const group = press('',() => {
        grouped = !grouped;
        try { localStorage.setItem('belltower.chats.grouped',String(grouped)); } catch {}
        render(); list.querySelector('.group')?.focus();
      },'group');
      group.title = 'Group chats by workspace';
      group.setAttribute('aria-label',group.title); group.setAttribute('aria-pressed',String(grouped));
      group.innerHTML = '<svg viewBox="0 0 18 18" aria-hidden="true"><path d="M2.5 4.5h12m-9 4.5h9m-9 4.5h9"/></svg>';
      const filtered = scope ? entries.filter(e => e.key === scope) : entries;
      const heading = filtered.length === 1 && scope ? filtered[0].name : grouped ? 'By workspace' : 'Recent chats';
      nav.append(node('span',heading),group);
      const items = filtered.flatMap(e => (e.recent || []).map(item => ({...item,e})));
      const caption = e => entries.some(other => other.key !== e.key && other.name === e.name)
        ? e.name+' · '+(e.device ? 'This computer' : e.ownerName)+' · '+(e.route.match(/\/connect\/([a-f0-9]{8})/)?.[1] || 'Local')
        : e.name;
      const visited = new Set(recent.filter(x => x.kind === 'chat').map(x => x.id));
      for (const [id,row] of rows) if ((!scope || active === scope) && !visited.has(id)) items.push({e:current,id,kind:'chat',title:chatName(row),opened:0});
      items.sort((a,b) => b.opened-a.opened);
      const itemNode = ({e,kind,id,title}) => {
        const wrap = node('div',undefined,'line');
        const description = caption(e) === e.name ? [e.name,e.ownerName].filter(Boolean).join(' · ') : caption(e);
        const label = (kind === 'dm' ? 'DM · ' : '')+title;
        wrap.title = label+' — '+description;
        const dot = node('span',undefined,'dot');
        const tone = [...e.key].reduce((hash,c) => (hash*31+c.charCodeAt(0))>>>0,0)%4;
        dot.style.setProperty('--dot',['#65937e','#7292b8','#af8a41','#b77f68'][tone]);
        dot.setAttribute('aria-hidden','true');
        if (e === current && kind === 'chat' && rows.has(id)) {
          const slot = node('slot'); slot.name = 'chat-'+id;
          wrap.append(slot);
        } else {
          const button = press(label,() => {
            if (e === current && kind === 'dm') peers.get(id)?.click();
            else open(e.key,kind,id);
          },'entry');
          button.setAttribute('aria-label',label+' · '+description);
          wrap.append(button);
        }
        wrap.append(dot);
        return wrap;
      };
      const sections = grouped ? entries.flatMap(e => {
        const groupItems = items.filter(item => item.e === e);
        if (!groupItems.length) return [];
        const details = node('details'), heading = node('summary',caption(e));
        details.open = expanded.get(e.key) ?? e === current;
        details.ontoggle = () => { if (details.isConnected) expanded.set(e.key,details.open); };
        details.append(heading,...groupItems.map(itemNode));
        return [details];
      }) : items.map(itemNode);
      if (!sections.length && scope && scope !== active) {
        sections.push(press('Open workspace',() => open(scope,'workspace'),'entry'));
      }
      list.replaceChildren(nav,...sections);
    }
    const observer = new MutationObserver(render);
    observer.observe(chats,{childList:true}); observer.observe(contacts,{childList:true});
    document.addEventListener('visibilitychange',render);
    document.getElementById('new-chat')?.addEventListener('click', event => {
      if (!scope || scope === active || (isolated && !event.isTrusted)) return;
      event.preventDefault(); event.stopImmediatePropagation(); open(scope,'new');
    },true);
    const update = (next,key,hosts = []) => {
      entries = next; active = key; owned = hosts;
      if (scope && !entries.some(e => e.key === scope)) scope = '';
      render();
    };
    update.filter = key => {
      scope = entries.some(e => e.key === key) ? key : '';
      document.getElementById('sidebar')?.classList.toggle('other-workspace',Boolean(scope && scope !== active));
      render();
    };
    return update;
  };
})();
