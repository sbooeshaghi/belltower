import {ownedHosts} from './host-directory.mjs';
import {routerSubject} from './live.mjs';
import {$} from './dom.mjs';
import {providerKeySettings} from './provider-keys.mjs';

export function bindSettings({mode, showWorkspace, hideWorkspace, loadApproval}) {
  const showKeys = providerKeySettings(mode);
  const links = [...$('settings-page').querySelectorAll('.settings-nav a')];
  const locationPath = () => location.pathname+location.search;
  function route() {
    const match = /^#settings(?:\/(general|models|search|connections))?$/.exec(location.hash);
    const open = Boolean(match);
    $('settings-page').hidden = !open;
    $('app').classList.toggle('in-settings',open);
    $('settings').setAttribute('aria-expanded',String(open));
    if (!open) { showKeys(null); showWorkspace(); return; }
    hideWorkspace();
    const section = match[1] || 'general';
    showKeys(({models:'model', search:'search'})[section]);
    for (const link of links) {
      const name = link.hash.split('/')[1];
      $('settings-'+name).hidden = name !== section;
      if (name === section) link.setAttribute('aria-current','page'); else link.removeAttribute('aria-current');
    }
    $('settings-'+section).querySelector('h2').focus({preventScroll:true});
    if (section === 'general') void loadApproval();
    if (section === 'connections' && routerSubject) {
      $('connections-directory').href = '/connect/account';
      const list = $('settings-hosts');
      list.replaceChildren();
      ownedHosts().then(hosts => {
        list.replaceChildren(...hosts.map(host => {
          const row = document.createElement('p'), label = document.createElement(host.online ? 'a' : 'span');
          label.textContent = host.name + (host.online ? ' · Online' : ' · Offline');
          if (host.online) label.href = host.route;
          row.append(label); return row;
        }));
      }).catch(error => { list.textContent = error.message; });
    }
  }
  for (const link of links) link.onclick = event => {
    event.preventDefault();
    history.replaceState(history.state,'',locationPath()+link.hash);
    route();
  };
  $('settings').onclick = () => {
    if (!$('settings-page').hidden) { $('leave-settings').click(); return; }
    history.pushState({workspaceSettings:true},'',locationPath()+'#settings/general');
    route();
  };
  $('leave-settings').onclick = () => {
    if (history.state?.workspaceSettings) history.back();
    else { history.replaceState(null,'',locationPath()); route(); }
    $('settings').focus();
  };
  window.addEventListener('hashchange',route);
  // A history entry that changes both the query and the fragment may only emit popstate.
  window.addEventListener('popstate',route);
  return route;
}
