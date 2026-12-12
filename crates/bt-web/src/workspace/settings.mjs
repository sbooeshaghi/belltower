import {$} from './dom.mjs';
import {providerKeySettings} from './provider-keys.mjs';

export function bindSettings({mode, showWorkspace, hideWorkspace, loadApproval, modelCredentialsChanged}) {
  const {show:showKeys, accountChanged} = providerKeySettings(mode,modelCredentialsChanged);
  const links = [...$('settings-page').querySelectorAll('.settings-nav a')];
  const locationPath = () => location.pathname+location.search;
  const filter = $('settings-filter');
  let returnFocus;
  function filterSections() {
    const words = filter.value.trim().toLowerCase().split(/\s+/);
    for (const link of links) {
      const terms = (link.textContent + ' ' + link.dataset.keywords).toLowerCase();
      link.hidden = !words.every(word => terms.includes(word));
    }
    $('settings-no-match').hidden = links.some(link => !link.hidden);
  }
  filter.oninput = filterSections;
  filter.onkeydown = event => {
    if (event.key === 'Escape' && filter.value) {
      event.preventDefault(); filter.value = ''; filterSections();
    } else if (event.key === 'Enter') {
      event.preventDefault(); links.find(link => !link.hidden)?.click();
    }
  };
  function route() {
    const match = /^#settings(?:\/(account|general|keys|workspaces|connections))?$/.exec(location.hash);
    const open = Boolean(match);
    $('settings-page').hidden = !open;
    $('app').classList.toggle('in-settings',open);
    $('settings').setAttribute('aria-expanded',String(open));
    if (!open) {
      showKeys(null); showWorkspace();
      if (filter.value) { filter.value = ''; filterSections(); }
      if (returnFocus?.getClientRects().length) returnFocus.focus({preventScroll:true});
      returnFocus = null;
      return;
    }
    hideWorkspace();
    const section = match[1] === 'connections' ? 'workspaces' : match[1] || 'general';
    showKeys(section === 'keys');
    for (const link of links) {
      const name = link.hash.split('/')[1];
      $('settings-'+name).hidden = name !== section;
      if (name === section) link.setAttribute('aria-current','page'); else link.removeAttribute('aria-current');
    }
    $('settings-'+section).querySelector('h2').focus({preventScroll:true});
    if (section === 'general') void loadApproval();

  }
  $('personal-provider-keys').onclick = event => { event.preventDefault(); open('keys'); };
  for (const link of links) link.onclick = event => {
    event.preventDefault();
    history.replaceState(history.state,'',locationPath()+link.hash);
    route();
  };
  function open(section, trigger) {
    const url = locationPath()+'#settings/'+section;
    if ($('settings-page').hidden) {
      returnFocus = trigger;
      history.pushState({workspaceSettings:true},'',url);
    } else history.replaceState(history.state,'',url);
    route();
  }
  $('settings').onclick = () => {
    if ($('settings-page').hidden) open('general',$('settings'));
    else $('leave-settings').click();
  };
  $('leave-settings').onclick = () => {
    if (history.state?.workspaceSettings) history.back();
    else { history.replaceState(null,'',locationPath()); route(); }
  };
  window.addEventListener('hashchange',route);
  // A history entry that changes both the query and the fragment may only emit popstate.
  window.addEventListener('popstate',route);
  return {route,open,accountChanged};
}
