import {$, button, element} from './dom.mjs';

// Paths are relative to one workspace. A trailing slash identifies a folder.
export function workspacePath(value) {
  const parts = [];
  for (const part of value.split('/')) {
    if (part === '..') {
      if (!parts.length) throw new Error('Path is outside the workspace.');
      parts.pop();
    } else if (part && part !== '.') {
      if (/[:\\\u0000-\u001f]/u.test(part)) throw new Error('Enter a workspace file or folder path.');
      parts.push(part);
    }
  }
  const path = parts.join('/');
  return path && /(?:\/|(?:^|\/)\.{1,2})$/.test(value) ? path+'/' : path;
}

export function browserDestination(value, knownPaths = []) {
  const input = value.trim();
  const path = workspacePath(input);
  if (path && !input.includes('/') && !knownPaths.includes('/'+path)) {
    const matches = knownPaths.filter(item => item.toLowerCase().includes(input.toLowerCase()));
    if (matches.length === 1) return {kind:'files', path:matches[0].slice(1)};
    if (matches.length) return {kind:'matches', query:input, paths:matches};
  }
  return {kind:'files', path:knownPaths.includes('/'+path+'/') ? path+'/' : path};
}

const labels = {home:'New tab', files:'Files', terminal:'Terminal', matches:'File search', graph:'Agent graph'};
const tabLabel = page => page.kind === 'files' && page.path ? page.path.split('/').filter(Boolean).at(-1) : labels[page.kind];

export function fileBrowser(show, dispose = () => {}, allowWorkspaceTools = true) {
  let tabs = [], current, recent = [];
  const page = () => current.history[current.index];
  function redraw(focusTab = false) {
    const active = page();
    const tabList = $('file-tabs');
    tabList.replaceChildren(...tabs.map(tab => {
      const label = tabLabel(tab.history[tab.index]);
      const wrapper = element('span', null, 'file-tab');
      const select = button(label, () => { current = tab; redraw(true); });
      select.title = tab.history[tab.index].path || label;
      select.setAttribute('aria-current',String(tab === current));
      const close = button('×', () => {
        const position = tabs.indexOf(tab);
        for (const entry of tab.history) dispose(entry);
        tabs.splice(position,1);
        if (!tabs.length) { newTab(); return; }
        if (tab === current) current = tabs[Math.min(position, tabs.length - 1)];
        redraw(true);
      });
      close.setAttribute('aria-label','Close ' + label);
      wrapper.append(select,close);
      return wrapper;
    }));
    const visible = tabList.querySelector('[aria-current="true"]');
    visible.scrollIntoView({block:'nearest',inline:'nearest'});
    if (focusTab) visible.focus({preventScroll:true});
    const home = active.kind === 'home';
    const recentFiles = $('browser-recent');
    recentFiles.hidden = !home || !allowWorkspaceTools || !recent.length;
    recentFiles.querySelector('ul').replaceChildren(...(recentFiles.hidden ? [] : recent).map(path => {
      const row = element('li'), link = button(path,() => open(path),'file-link');
      link.title = '/'+path; row.append(link); return row;
    }));
    $('browser-home').hidden = !home;
    $('file-location').hidden = home || active.kind === 'graph';
    $('file-back').disabled = current.index === 0;
    $('file-forward').disabled = current.index === current.history.length - 1;
    const address = $('file-address');
    address.value = active.kind === 'files' ? '/'+active.path : '';
    address.placeholder = labels[active.kind];
    address.setCustomValidity('');
    show(active);
  }
  function newTab(initial = {kind:'home'}, focus = true) {
    current = {history:[initial], index:0};
    tabs.push(current);
    redraw();
    if (focus && initial.kind === 'home') {
      const control = allowWorkspaceTools ? $('launch-address') : $('browser-home').querySelector('[data-page=graph]');
      if (!control.hidden) control.focus({preventScroll:true});
    }
  }
  function navigate(target) {
    if (!allowWorkspaceTools && target.kind !== 'home' && target.kind !== 'graph') return;
    if (!current) { newTab(target); return; }
    if (JSON.stringify(page()) !== JSON.stringify(target)) {
      for (const entry of current.history.splice(++current.index,Infinity,target)) dispose(entry);
    }
    redraw();
  }
  function open(path) {
    const target = {kind:'files', path};
    if (!path || path.endsWith('/')) { navigate(target); return; }
    const existing = tabs.find(tab => tab.history[tab.index].kind === 'files' && tab.history[tab.index].path === path);
    if (existing) { current = existing; redraw(true); }
    else if (page().kind === 'files') newTab(target);
    else navigate(target);
  }
  function openGraph() {
    const existing = tabs.find(tab => tab.history[tab.index].kind === 'graph');
    if (existing) { current = existing; redraw(true); }
    else if (page().kind === 'home') navigate({kind:'graph'});
    else newTab({kind:'graph'});
  }
  function bindAddress(input) {
    input.oninput = () => input.setCustomValidity('');
    input.form.onsubmit = event => {
      event.preventDefault();
      try {
        const target = browserDestination(input.value, Array.from($('file-paths').options, o => o.value));
        navigate(target);
        $('launch-address').value = '';
      } catch (error) { input.setCustomValidity(error.message); input.reportValidity(); }
    };
  }
  bindAddress($('file-address')); bindAddress($('launch-address'));
  $('new-tab').onclick = () => newTab();
  $('file-back').onclick = () => { if (current.index > 0) { current.index--; redraw(); } };
  $('file-forward').onclick = () => { if (current.index + 1 < current.history.length) { current.index++; redraw(); } };
  for (const launch of $('browser-home').querySelectorAll('[data-page]')) launch.onclick = () => {
    const kind = launch.dataset.page;
    navigate(kind === 'files' ? {kind,path:''} : {kind});
  };
  return {open, openGraph, page:() => current && page(), navigate,
    recordOpened(path) { recent = [path,...recent.filter(previous => previous !== path)].slice(0,6); },
    detach() { const state = {tabs,current,recent}; tabs = []; recent = []; current = null; return state; },
    restore(state) { for (const tab of tabs) for (const entry of tab.history) dispose(entry); ({tabs,current,recent} = state); redraw(); },
    reset() { for (const tab of tabs) for (const entry of tab.history) dispose(entry); tabs = []; recent = []; newTab({kind:'home'}, false); },
    refresh() { if (current) show(page()); }};
}
