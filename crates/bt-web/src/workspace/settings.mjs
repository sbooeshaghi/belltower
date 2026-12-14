import {$} from './dom.mjs';
import {providerKeySettings} from './provider-keys.mjs';

export function bindSettings({mode, showWorkspace, hideWorkspace, loadApproval, modelCredentialsChanged}) {
  const {show:showKeys, accountChanged} = providerKeySettings(mode,modelCredentialsChanged);
  const links = [...$('settings-page').querySelectorAll('.settings-nav a')];
  const locationPath = () => location.pathname+location.search;
  const filter = $('settings-filter');
  const page = $('settings-page');
  let returnFocus;
  function filterSections() {
    const words = filter.value.trim().toLowerCase().split(/\s+/);
    for (const link of links) {
      const terms = (link.textContent + ' ' + link.dataset.keywords).toLowerCase();
      link.hidden = !words.every(word => terms.includes(word));
    }
    for (const group of page.querySelectorAll('.settings-category')) group.hidden = Boolean(filter.value.trim());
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
    page.hidden = !open;
    $('app').classList.toggle('in-settings',open);
    $('settings').setAttribute('aria-expanded',String(open));
    // A search chooses a section. Leave the other sections reachable afterwards.
    if (filter.value) { filter.value = ''; filterSections(); }
    if (!open) {
      showKeys(null); showWorkspace();
      if (returnFocus?.getClientRects().length) returnFocus.focus({preventScroll:true});
      returnFocus = null;
      return;
    }
    hideWorkspace();
    page.querySelector('.settings-content').scrollTop = 0;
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
    if (page.hidden) {
      returnFocus = trigger || document.activeElement;
      history.pushState({workspaceSettings:true},'',url);
    } else history.replaceState(history.state,'',url);
    route();
  }
  $('settings').onclick = () => open('general',$('settings'));
  $('leave-settings').onclick = () => {
    if (history.state?.workspaceSettings) history.back();
    else {
      const draft = !new URL(location.href).searchParams.has('task') && (mode.desktop || mode.hosted);
      history.replaceState(null,'',locationPath()+(draft ? '#new-chat' : ''));
      route();
    }
  };
  page.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !event.defaultPrevented && !event.isComposing) {
      event.preventDefault();
      $('leave-settings').click();
    }
  });
  window.addEventListener('hashchange',route);
  // A history entry that changes both the query and the fragment may only emit popstate.
  window.addEventListener('popstate',route);
  return {route,open,accountChanged};
}
