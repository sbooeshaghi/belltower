import {bindSettings} from './assets/settings.mjs';
import {bindNotifications,bindAccountMenu,displayAccount,participantAvatar} from './assets/app.mjs';
import {cachedHostDirectory} from './assets/chat-start.mjs';
import {$,button,element} from './assets/dom.mjs';
import {conversationBrowser} from './inbox-browser.mjs';
import {roomCatalog} from './inbox-directory.mjs';

export function chatShell({desktop,subject,name,view,select,agents,agentCount,refreshHosts}) {
  const app = $('app');
  const browser = conversationBrowser(agents,desktop);
  const {compactTrays:compact,toggleSidebar:toggle} = browser.trays;
  const contacts = button('Add contact…', view.contact,'sidebar-item');
  const group = button('New group', view.group,'sidebar-item');
  contacts.id='new-contact';
  group.id='new-group';
  const actions = element('div');
  actions.slot='contact-actions';
  const hosts = element('div');
  actions.append(contacts,group,hosts);
  $('chats').append(actions);
  function choose() {
    if (!latest?.rooms.length) { view.devices(); return; }
    if ($('sidebar').hidden) toggle(true);
    $('chats').setAttribute('data-find-people','');
    if (location.hash === '#new') history.replaceState(null,'',location.pathname+(latest.room ? '#'+latest.room.id : ''));
  }
  displayAccount(name || subject,participantAvatar(name || subject,'person:'+subject));
  $('account-id-row').hidden=false;
  $('account-id').textContent=subject;
  $('account-menu-workspace').textContent='OpenSci';
  $('account-space').closest('div').hidden=true;
  $('settings-account').querySelector('.section-hint').hidden=true;
  $('signout').hidden=false;
  const devices = button('Messaging devices',view.devices,'control');
  devices.id='manage-devices';
  $('signout').before(devices);
  const keys = accountProviders(subject,agents,view,() => latest,refreshHosts);
  const settings = bindSettings({mode:{},showWorkspace:()=>{},hideWorkspace:()=>{},loadApproval:()=>{},
    refreshHosts:() => refreshHosts().catch(() => {}),keySource:keys.load,modelCredentialsChanged:agents.credentialsChanged});
  keys.selector.onchange = settings.accountChanged;
  $('host-note').querySelector('button').onclick = () => {
    $('agent-dialog').close();
    settings.open('workspaces',$('add-agent'));
  };
  bindAccountMenu(settings.open);
  const prefs = 'opensci.preferences.'+subject+'.';
  for (const id of ['enter-to-send','show-timestamps']) {
    const control = $(id);
    control.checked=localStorage.getItem(prefs+id)!=='false';
    const apply = () => app.classList.toggle('hide-timestamps',!$('show-timestamps').checked);
    control.onchange = () => { localStorage.setItem(prefs+id,String(control.checked)); apply(); };
    apply();
  }
  $('loading').hidden = true;
  app.classList.add('account-chat');
  let catalog = [];
  const notice=$('message-notice');
  function dismiss() {
    notice.hidden=true;
    delete notice.dataset.room;
    delete notice.dataset.source;
    $('notice-open').replaceChildren();
    $('notice-announcement').textContent='';
  }
  $('notice-dismiss').onclick=dismiss;
  $('notice-open').onclick=() => {
    const id=notice.dataset.room;
    dismiss();
    if (id) { navigate(id); settings.route(); }
  };
  const notices = bindNotifications(() => catalog.filter(row => row.unread).map(row =>
    button((latest.rooms.find(room => room.id === row.id)?.state === 'incoming' ? 'Contact request from ' : row.id===notice.dataset.room ? 'Task complete in ' : 'New message in ')+row.title,() => navigate(row.id),'sidebar-item')),() => toggle(true));
  let latest, show, launched = false;
  const directory = desktop ? [] : cachedHostDirectory(subject);
  function navigate(id) {
    if (id === 'settings' || id.startsWith('settings/')) return;
    notices.showNotifications(false);
    if (compact.matches) toggle(false);
    if (id === 'new') {
      return choose();
    }
    select(id);
  }
  if (!desktop) {
    $('new-chat').onclick = $('toolbar-new-chat').onclick = choose;
    show = window.mountChatDirectory({
      messages:id => navigate(id || 'new'),
      open(key,kind,id) {
        const entry = directory.find(e=>e.key===key);
        if (!entry) return;
        const url = new URL(entry.key,location.origin);
        if (kind === 'chat') url.searchParams.set('task',id);
        if (kind === 'dm') url.hash = 'dm/'+encodeURIComponent(id);
        view.navigate(url);
      },
      openHost(route) { if (latest.hosts.some(h => '/connect/'+h.pin+'/workspace' === route)) view.navigate(route+'#new-chat'); },
    });
  }
  window.addEventListener('hashchange',() => {
    for (const dialog of document.querySelectorAll('dialog[open]')) dialog.close();
    navigate(location.hash.slice(1));
  });
  return {
    completed(id) {
      // Only the initiating page calls this after the answer receipt. History
      // reads, other agents, and resumed watchers never ring the bell.
      const row=catalog.find(r=>r.id===id);
      if (!row || (latest.room?.id===id && !document.hidden && document.hasFocus() && $('settings-page').hidden)) return;
      notice.dataset.room=id;
      notice.dataset.source='agent';
      notice.hidden=false;
      $('notice-open').textContent='Task complete in '+row.title;
      $('notice-announcement').textContent=$('notice-open').textContent;
      notices.drawNotifications();
    },
    openKeys() { settings.open('keys'); },
    leaveRoom() { browser.reset(); },
    update(state) {
      latest = state;
      if (state.loading) return;
      app.hidden=false;
      group.disabled = state.rooms.filter(r=>r.state==='ready' && r.people.length===2 && !r.group).length < 2;
      browser.update(state);
      const active = state.room?.id || '';
      if ($('chats').dataset.activeRoom !== active) $('chats').dataset.activeRoom = active;
      if (!notice.hidden && (!state.rooms.some(r=>r.id===notice.dataset.room && r.state==='ready') ||
          (active===notice.dataset.room && !document.hidden && document.hasFocus() && $('settings-page').hidden))) dismiss();
      catalog = roomCatalog(state.rooms,subject,agentCount);
      const json=JSON.stringify(catalog);
      if ($('chats').dataset.accountCatalog !== json) {
        $('chats').dataset.accountCatalog=json;
        notices.drawNotifications();
      }
      if (show) {
        const owned = state.hosts.map(h=>({...h,route:'/connect/'+h.pin+'/workspace'}));
        if (hosts.dataset.list !== JSON.stringify(owned)) {
          hosts.dataset.list = JSON.stringify(owned);
          hosts.replaceChildren(...owned.map(h => {
            const row=button('Agent on '+h.name+(h.online ? '' : ' · Offline'),() => {
              if (/^[0-9a-f]{64}$/.test(h.pin)) view.navigate(h.route+'#new-chat');
            },'sidebar-item');
            row.disabled = !h.online;
            return row;
          }));
        }
        show([...directory,{key:'account',catalog}],'account',owned);
      }
      if (!launched) {
        launched=true;
        if (location.hash === '#new') choose();
        else if (location.hash.startsWith('#settings/')) settings.route();
      }
    },
    clear() {
      dismiss();
      settings.clear();
      browser.clear();
      delete $('chats').dataset.activeRoom;
      delete $('chats').dataset.accountCatalog;
      actions.remove();
      app.hidden=true;
    }
  };
}

// Reuse the host editor for add, discovery and test. With no host the
// signed-in user can still maintain existing OpenSci keys on this page.
function accountProviders(subject,agents,view,current,refreshHosts) {
  const selector = element('select'), label = element('label','Host');
  selector.setAttribute('aria-label','Provider host');
  selector.className = 'control';
  label.append(' ',selector);
  $('key-location').before(label);
  label.hidden = true;
  const browse = $('browse-models');
  async function load(signal,opening) {
    if (opening) {
      label.hidden = browse.hidden = true;
      await refreshHosts(signal);
      signal.throwIfAborted();
    }
    const state = current();
    const hosts = state.hosts.filter(h => h.online);
    const preferred = opening ? state.agent?.pin ?? hosts[0]?.pin : selector.value;
    selector.replaceChildren(...hosts.map(host => new Option(host.name,host.pin)),new Option('OpenSci account',''));
    selector.value = hosts.some(h => h.pin === preferred) ? preferred : '';
    label.hidden = !hosts.length;
    const pin = selector.value;
    browse.hidden = true;
    signal.addEventListener('abort',() => { browse.hidden = true; browse.onclick = null; },{once:true});
    if (pin) {
      const client = await agents.providerKeys(pin);
      if (!signal.aborted) {
        browse.hidden = false;
        browse.onclick = async () => {
          try {
            const {models} = await agents.options(pin);
            if (!signal.aborted && models.connections.length) return view.browseModels(models);
            if (!signal.aborted) $('key-location').textContent = 'Add a model provider to browse models.';
          } catch { if (!signal.aborted) $('key-location').textContent = 'Could not load models from this host.'; }
        };
      }
      return {client};
    }
    const response = await fetch('/connect/keys/list',{cache:'no-store',redirect:'error',signal});
    if (!response.ok) throw new Error('Could not load your account keys.');
    const account = await response.json();
    if (account.subject !== subject) throw new Error('Your account changed.');
    const credentials = account.keys.map(target => ({kind:target.kind,id:target.id,label:target.id,
      custom:true,account:true,account_target:target,writable:true,stored:true}));
    return {inventory:{credentials},description:'Connect a host to add or test a provider.',
      async change(row,action,body) {
        if (signal.aborted || !['set','remove'].includes(action)) throw new Error('Reopen API keys.');
        const result = await fetch('/connect/keys/'+(action === 'set' ? 'save' : 'remove'),{
          method:'POST',redirect:'error',headers:{'Content-Type':'application/json'},
          body:JSON.stringify({subject,target:row.account_target,...body})});
        if (!result.ok) throw new Error('Could not update this key.');
        return {credential:row};
      }};
  }
  return {selector,load};
}
