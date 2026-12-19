import {$} from './dom.mjs';
import {providerKeySettings} from './provider-keys.mjs';

function storageSettings(live) {
  const form = $('storage-settings'), notice = $('storage-notice'), fields = $('storage-fields');
  const folder = $('storage-limit'), reserve = $('storage-reserve'), save = $('save-storage');
  const meter = $('storage-used'), summary = $('storage-summary');
  const mib = 1024 ** 2;
  const size = bytes => bytes >= 1024*mib ? (bytes/(1024*mib)).toFixed(1)+' GiB' : Math.ceil(bytes/mib)+' MiB';
  let pending = false;
  async function refresh(body) {
    if (pending) return;
    pending = true;
    form.hidden = false;
    save.disabled = folder.disabled = reserve.disabled = true;
    notice.textContent = body ? 'Saving…' : 'Checking storage…';
    try {
      const {limits, used_bytes:used, free_bytes:free} = await live.json('/storage',body);
      folder.value = limits.folder_mib;
      reserve.value = limits.reserve_mib;
      meter.max = limits.folder_mib * mib;
      meter.value = used;
      meter.hidden = fields.hidden = false;
      summary.textContent = size(used)+' of '+size(meter.max)+' used · '+size(free)+' free on host';
      const full = used >= meter.max || free <= limits.reserve_mib*mib;
      notice.textContent = full ? 'Writes paused. Free space or adjust the limits to continue.'
        : used >= meter.max*0.9 ? 'This folder is nearly full.' : body ? 'Limits saved.' : '';
    } catch {
      notice.textContent = body ? 'Could not confirm the limits. Reopen Hosts to check them.' : 'Storage information is unavailable. Reopen Hosts to retry.';
    } finally {
      pending = false;
      save.disabled = folder.disabled = reserve.disabled = false;
    }
  }
  form.onsubmit = event => {
    event.preventDefault();
    void refresh({folder_mib:folder.valueAsNumber,reserve_mib:reserve.valueAsNumber});
  };
  return () => refresh();
}

export function bindSettings({mode, live, showWorkspace, hideWorkspace, loadApproval, modelCredentialsChanged, keySource, refreshHosts}) {
  const canManage = mode.hosted ? mode.hosted.manage_storage : mode.desktop && mode.sandbox;
  const showStorage = live && canManage ? storageSettings(live) : null;
  const {show:showKeys, accountChanged} = providerKeySettings(mode,modelCredentialsChanged,keySource);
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
  function route(restoreTask = true) {
    const match = /^#settings(?:\/(account|general|keys|workspaces|connections))?$/.exec(location.hash);
    const open = Boolean(match);
    page.hidden = !open;
    $('app').classList.toggle('in-settings',open);
    $('settings').setAttribute('aria-expanded',String(open));
    // A search chooses a section. Leave the other sections reachable afterwards.
    if (filter.value) { filter.value = ''; filterSections(); }
    if (!open) {
      showKeys(null); showWorkspace(restoreTask);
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
    if (section === 'workspaces') { void showStorage?.(); void refreshHosts?.(); }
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
  return {route,open,accountChanged,clear:() => showKeys(false)};
}
