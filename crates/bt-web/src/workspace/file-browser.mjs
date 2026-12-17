import {$, button, dropdown, element} from './dom.mjs';
import {fileIcon} from './files.mjs';

// Paths are relative to one workspace. A trailing slash identifies a folder.
const isFolder = path => !path || path.endsWith('/');

export function workspacePath(value) {
  const parts = [];
  for (const part of value.split('/')) {
    if (part === '..') {
      if (!parts.length) throw new Error('Path is outside the project.');
      parts.pop();
    } else if (part && part !== '.') {
      if (/[:\\\u0000-\u001f]/u.test(part)) throw new Error('Enter a project file or folder path.');
      parts.push(part);
    }
  }
  const path = parts.join('/');
  return path && /(?:\/|(?:^|\/)\.{1,2})$/.test(value) ? path+'/' : path;
}

// Display the path on the selected host, but send only paths under the chat root.
export function browserDestination(value, knownPaths = [], base = '/', currentPath = '') {
  let input = value.trim();
  if (/^[a-z]:\//i.test(base)) input = input.replaceAll('\\','/');
  if (!input || input === base.slice(0,-1)) return {kind:'files',path:''};
  const absolute = /^(?:[a-z]:)?\//i.test(input);
  if (absolute && !input.startsWith(base)) throw new Error('Choose a file or folder inside '+base);
  const folder = currentPath.slice(0,currentPath.lastIndexOf('/')+1);
  const path = workspacePath(absolute ? input.slice(base.length) : folder+input);
  if (path && (currentPath.startsWith(path+'/') || knownPaths.includes(base+path+'/')))
    return {kind:'files',path:path+'/'};
  if (!isFolder(path) && !input.includes('/') && !knownPaths.includes(base+path)) {
    const matches = knownPaths.filter(item => item.startsWith(base+folder) &&
      item.slice(base.length).toLowerCase().includes(input.toLowerCase()));
    if (matches.length === 1) return {kind:'files', path:matches[0].slice(base.length)};
    if (matches.length) return {kind:'matches',query:input,paths:matches};
  }
  return {kind:'files',path};
}

const labels = {home:'New tab', files:'Files', terminal:'Terminal', matches:'File search', graph:'Agent graph'};
const tabLabel = page => page.kind === 'files' && page.path ? page.path.split('/').filter(Boolean).at(-1) : labels[page.kind];

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
  const use = document.createElementNS(svg.namespaceURI,'use');
  svg.setAttribute('class','glyph');
  svg.setAttribute('aria-hidden','true');
  use.setAttribute('href','#i-'+name);
  svg.append(use);
  return svg;
}

// Long names truncate before the extension, so similar exports stay distinguishable.
function keepExtension(item, label) {
  const suffix = label.match(/\.[a-z0-9]{1,8}$/i)?.[0];
  if (suffix && label.length > 16) {
    item.classList.add('file-name');
    item.replaceChildren(element('span',label.slice(0,-suffix.length)),suffix);
  }
}

const byName = new Intl.Collator(undefined,{numeric:true,sensitivity:'base'});
const sortedNames = entries => [...entries].sort((a,b) => Number(isFolder(b))-Number(isFolder(a)) || byName.compare(a,b));

export function fileBrowser(show, {dispose, allowWorkspaceTools, base, directory}) {
  let tabs = [], current, recent = [];
  const page = () => current.history[current.index];
  const address = $('file-address'), crumbs = $('file-crumbs'), edit = $('file-edit');
  const choices = $('path-choices'), menu = dropdown(choices,{align:'start',positionAt:$('file-field')});
  const location = path => base()+path;
  function editPath() {
    menu.close();
    crumbs.hidden = edit.hidden = true;
    address.hidden = false;
    address.focus();
    address.select();
  }
  function showChoices(anchor, path, selected) {
    const status = element('p','Loading…');
    status.setAttribute('role','status');
    choices.replaceChildren(status);
    if (!menu.open(anchor)) return;
    async function populate(after = '') {
      try {
        const {entries,next} = await directory(path,after);
        if (!status.isConnected || !menu.visible()) return;
        let first;
        for (const name of sortedNames(entries)) {
          const option = link(path+name,name.replace(/\/$/,''));
          if (name === selected) option.setAttribute('aria-current','true');
          first ??= option;
          status.before(option);
        }
        if (next) status.replaceChildren(button('More',() => {
          status.textContent = 'Loading…';
          void populate(next);
        },'text-button'));
        else if (!choices.querySelector('.file-link')) status.textContent = 'Empty folder';
        else status.remove();
        if (choices.contains(document.activeElement) || document.activeElement === anchor ||
            document.activeElement === document.body) {
          first?.focus({preventScroll:!after});
        }
      } catch (error) { status.textContent = error.message; }
    }
    void populate();
  }
  function pathMenu(label, onClick, hiddenFolders = false) {
    const trigger = button(hiddenFolders ? '…' : null,onClick,hiddenFolders ? 'path-overflow' : 'path-arrow');
    trigger.append(icon('chevron'));
    trigger.title = label;
    trigger.setAttribute('aria-label',label);
    trigger.setAttribute('aria-controls',choices.id);
    trigger.setAttribute('aria-expanded','false');
    return trigger;
  }
  const overflow = pathMenu('Show hidden folders',() => {
    const hidden = crumbs.querySelectorAll('.path-step[hidden] .path-part');
    choices.replaceChildren(...Array.from(hidden,part => link(part.dataset.path,part.textContent)));
    menu.open(overflow);
  },true);

  // Measure the actual labels before shortening the path. Keep the current item
  // and its closest parent first, then the root and as much of the tail as fits.
  function fitPath() {
    if (!overflow.isConnected || !crumbs.clientWidth) return;
    const steps = [...crumbs.querySelectorAll('.path-step')];
    const leaf = steps.at(-1);
    for (const step of steps) step.hidden = false;
    overflow.hidden = false;
    leaf.style.flexShrink = '0';
    const widths = steps.map(step => step.getBoundingClientRect().width);
    const available = crumbs.clientWidth, more = overflow.getBoundingClientRect().width;
    leaf.style.flexShrink = '';
    overflow.hidden = widths.reduce((sum,width) => sum+width,0) <= available;
    if (overflow.hidden) return;

    let room = available - more - widths.at(-1);
    const parent = widths.length > 2 ? widths.at(-2) : 0;
    steps[0].hidden = widths[0] + (parent <= room ? parent : 0) > room;
    if (!steps[0].hidden) room -= widths[0];
    for (let i = steps.length - 2; i > 0; i--) {
      room -= widths[i];
      steps[i].hidden = room < 0;
    }
  }
  new ResizeObserver(fitPath).observe(crumbs);

  function showLocation() {
    const active = page(), files = active.kind === 'files';
    menu.close();
    choices.replaceChildren();
    crumbs.replaceChildren();
    address.value = files ? location(active.path) : active.query || '';
    address.placeholder = active.kind === 'home' ? 'Search files or enter a path' : labels[active.kind];
    address.setCustomValidity('');
    address.hidden = files;
    crumbs.hidden = edit.hidden = !files;
    if (!files) return;

    const names = active.path.match(/[^/]+\/?/gu) || [];
    const root = base().slice(0,-1) || '/';
    crumbs.title = address.value;
    let path = '';
    for (const [index,name] of [root,...names].entries()) {
      if (index) path += name;
      const target = path;
      const current = target === active.path;
      const step = element('span',null,'path-step');
      const part = button(index ? name.replace(/\/$/,'') : root,current ? editPath : () => open(target),'path-part');
      part.dataset.path = target;
      if (!index) part.id = 'file-root';
      if (current) part.setAttribute('aria-current','location');
      part.title = location(target);
      step.append(part);
      if (isFolder(target)) {
        step.append(pathMenu('Contents of '+location(target),
          event => showChoices(event.currentTarget,target,names[index])));
      } else keepExtension(part,name);
      crumbs.append(step);
    }
    if (names.length) {
      crumbs.firstElementChild.after(overflow);
      fitPath();
    }
  }
  edit.onclick = editPath;
  crumbs.onclick = event => { if (!event.target.closest('button')) editPath(); };
  address.onblur = () => { if (current && page().kind === 'files' && !address.hidden) showLocation(); };
  address.onkeydown = event => {
    if (event.key === 'Escape' && page().kind === 'files') {
      event.preventDefault();
      showLocation();
      edit.focus();
    }
  };

  function redraw(focusTab = false, focusContent = true) {
    const active = page();
    const tabList = $('file-tabs');
    tabList.replaceChildren(...tabs.map(tab => {
      const entry = tab.history[tab.index], label = tabLabel(entry);
      const wrapper = element('span', null, 'file-tab');
      const select = button(label, () => { current = tab; redraw(true); });
      if (entry.kind === 'files' && !isFolder(entry.path)) keepExtension(select,label);
      select.title = entry.kind === 'files' ? location(entry.path) : label;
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
    recentFiles.hidden = !home || !allowWorkspaceTools() || !recent.length;
    recentFiles.querySelector('ul').replaceChildren(...(recentFiles.hidden ? [] : recent).map(path => {
      const row = element('li');
      row.append(link(path,path));
      return row;
    }));
    $('browser-home').hidden = !home;
    $('file-back').disabled = current.index === 0;
    $('file-forward').disabled = current.index === current.history.length - 1;
    showLocation();
    show(active);
    if (focusContent && !focusTab && active.kind === 'files' && !$('details').hidden) {
      if (!$('file-preview').hidden) $('file-body').focus({preventScroll:true});
      else if (!$('details-body').hidden) focusList($('workspace-scope').hidden ? $('files') : $('project-files'));
    }
  }
  function newTab(initial = {kind:'home'}, focus = true) {
    current = {history:[initial], index:0};
    tabs.push(current);
    redraw();
    if (focus && initial.kind === 'home') {
      const control = $('file-location').hidden ? $('browser-home').querySelector('[data-page=graph]') : address;
      if (!control.hidden) control.focus({preventScroll:true});
    }
  }
  function navigate(target) {
    if (!allowWorkspaceTools() && target.kind !== 'home' && target.kind !== 'graph') return;
    if (!current) { newTab(target); return; }
    if (target.kind !== page().kind || target.path !== page().path || target.kind === 'matches') {
      for (const entry of current.history.splice(++current.index,Infinity,target)) dispose(entry);
    }
    redraw();
  }
  function open(path, separate = false) {
    if (!allowWorkspaceTools()) return;
    const target = {kind:'files',path};
    if (separate) newTab(target);
    else navigate(target);
  }
  function up() {
    const {kind,path} = page();
    if (kind !== 'files' || !path) return;
    const name = path.replace(/\/$/,'');
    const parent = name.slice(0,name.lastIndexOf('/')+1);
    const previous = current.history[current.index-1];
    if (previous?.kind === 'files' && previous.path === parent) $('file-back').click();
    else open(parent);
  }
  function link(path, label, expandable = false) {
    const folder = isFolder(path);
    const launch = event => {
      page().selection = path;
      open(path,event.metaKey || event.ctrlKey || event.button === 1);
    };
    const item = button(null,launch,'file-link');
    item.onauxclick = event => { if (event.button === 1) launch(event); };
    item.title = location(path);
    item.dataset.path = path;
    if (folder) {
      item.classList.add('folder');
      item.setAttribute('aria-description','Open folder');
    }
    const name = element('span',label);
    if (!folder) keepExtension(name,label);
    item.append(icon(folder ? 'folder' : fileIcon(path)),name);
    if (folder && !expandable) item.append(icon('chevron'));
    return item;
  }
  // The disclosure arrow peeks inside a folder without leaving this listing.
  function disclosure(item, path, label, actions) {
    const toggle = button(null,() => expand(branch.hidden),'icon-control folder-toggle');
    toggle.append(icon('chevron'));
    const branch = element('ul');
    item.append(branch);
    let generation = 0;
    async function populate(after = '') {
      const request = ++generation;
      const status = element('li','Loading…','folder-status');
      branch.append(status);
      try {
        const {entries,next} = await directory(path+'/',after);
        if (request !== generation || !branch.isConnected) return;
        status.remove();
        branch.append(...rows(entries,path+'/',actions));
        if (!after && !entries.length) branch.append(element('li','Empty folder','folder-status'));
        if (next) {
          const more = element('li');
          more.append(button('More files',() => { more.remove(); void populate(next); },'text-button'));
          branch.append(more);
        }
      } catch (error) {
        if (request === generation) status.textContent = error.message;
      }
    }
    function expand(on) {
      generation++;
      branch.hidden = !on;
      toggle.setAttribute('aria-expanded',String(on));
      toggle.setAttribute('aria-label',(on ? 'Collapse ' : 'Expand ')+label);
      branch.replaceChildren();
      if (on) { actions.expanded.add(path); void populate(); }
      else actions.expanded.delete(path);
    }
    expand(actions.expanded.has(path));
    return toggle;
  }
  function rows(entries, prefix, actions) {
    return sortedNames(entries).map(name => {
      const folder = isFolder(name), label = name.replace(/\/$/,''), path = prefix+label;
      const item = element('li'), row = element('div',null,'file-row');
      item.append(row);
      if (folder && actions) row.append(disclosure(item,path,label,actions));
      row.append(link(prefix+name,label,Boolean(actions)));
      if (actions) {
        const save = button(null,() => actions.download(path,folder),'icon-control file-save');
        save.title = 'Download '+label+(folder ? ' as ZIP' : '');
        save.setAttribute('aria-label',save.title);
        save.append(icon('download'));
        row.append(save);
      }
      return item;
    });
  }
  function listFiles(list, entries, prefix, actions) {
    const restore = list.contains(document.activeElement);
    const focused = document.activeElement.closest('.file-row')?.querySelector('.file-link').dataset.path;
    list.replaceChildren(...rows(entries,prefix,actions));
    if (restore) focusList(list,focused);
  }
  function focusList(list,path = page().selection) {
    const items = [...list.querySelectorAll('.file-link')];
    const selected = items.find(item => item.dataset.path === path);
    (selected || items[0] || list).focus();
  }
  function openGraph() {
    const existing = tabs.find(tab => tab.history[tab.index].kind === 'graph');
    if (existing) { current = existing; redraw(true); }
    else if (page().kind === 'home') navigate({kind:'graph'});
    else newTab({kind:'graph'});
  }
  address.oninput = () => address.setCustomValidity('');
  address.form.onsubmit = async event => {
    event.preventDefault();
    const source = page(), input = address.value;
    try {
      const known = Array.from($('file-paths').options, option => option.value);
      const target = browserDestination(input,known,base(),source.path);
      // A pasted folder outside the current listing may omit its trailing slash.
      if (target.kind === 'files' && !isFolder(target.path) && !known.includes(location(target.path))) {
        const split = target.path.lastIndexOf('/')+1;
        const {entries} = await directory(target.path.slice(0,split));
        if (entries.includes(target.path.slice(split)+'/')) target.path += '/';
      }
      if (current && page() === source && address.value === input && !address.hidden) navigate(target);
    } catch (error) {
      if (!current || page() !== source || address.value !== input || address.hidden) return;
      address.setCustomValidity(error.message);
      address.reportValidity();
    }
  };
  $('new-tab').onclick = () => newTab();
  $('file-back').onclick = () => { if (current.index > 0) { current.index--; redraw(); } };
  $('file-forward').onclick = () => { if (current.index + 1 < current.history.length) { current.index++; redraw(); } };
  for (const launch of $('browser-home').querySelectorAll('[data-page]')) launch.onclick = () => {
    const kind = launch.dataset.page;
    navigate(kind === 'files' ? {kind,path:''} : {kind});
  };
  $('details').addEventListener('keydown',event => {
    if (event.defaultPrevented || event.target.closest('.xterm')) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'l' && !$('file-location').hidden) {
      event.preventDefault(); editPath(); return;
    }
    if (event.target.closest('input, textarea')) return;
    if (page().kind === 'files' && (event.key === 'Backspace' || (event.altKey && event.key === 'ArrowUp'))) {
      event.preventDefault();
      up();
      return;
    }
    const list = event.target.closest('#project-files, #files, #browser-recent, #browser-panel');
    if (!list || !event.target.matches('.file-link')) return;
    const row = event.target.closest('.file-row');
    if (row && ['ArrowLeft','ArrowRight'].includes(event.key)) {
      event.preventDefault();
      const toggle = row.querySelector('.folder-toggle');
      const right = event.key === 'ArrowRight';
      if (toggle && toggle.getAttribute('aria-expanded') !== String(right)) toggle.click();
      else if (right) row.nextElementSibling?.querySelector('.file-link')?.focus();
      else row.closest('ul')?.closest('li')?.querySelector('.file-link')?.focus();
      return;
    }
    const items = [...list.querySelectorAll('.file-link')];
    const index = items.indexOf(event.target);
    const next = {ArrowDown:index+1,ArrowUp:index-1,Home:0,End:items.length-1}[event.key];
    if (next === undefined) return;
    event.preventDefault();
    items[Math.max(0,Math.min(next,items.length-1))].focus();
  });
  // Persist file routes only. A restored view must reopen each path through the
  // chat's current permissions, and must never start a terminal from history.
  function portablePage(page) {
    if (page?.kind === 'home') return {kind:'home'};
    if (page?.kind !== 'files' || typeof page.path !== 'string' || page.path.length > 4096) return null;
    try {
      if (workspacePath(page.path) === page.path) return {kind:'files',path:page.path};
    } catch {}
    return null;
  }
  function snapshot(state = {tabs,current,recent}) {
    const saved = [];
    let active = 0;
    for (const tab of state.tabs.slice(0,16)) {
      const start = Math.max(0,tab.index-15);
      const history = tab.history.slice(start,tab.index+16).map(portablePage);
      const index = history.slice(0,tab.index-start+1).filter(Boolean).length - 1;
      if (tab === state.current) active = saved.length;
      const routes = history.filter(Boolean);
      if (routes.length) saved.push({history:routes,index:Math.max(0,index)});
    }
    return {tabs:saved,active,recent:state.recent.slice(0,6)};
  }
  function restoreSnapshot(state) {
    if (!Array.isArray(state?.tabs) || !Array.isArray(state.recent)) return false;
    const restored = [];
    let active;
    for (const [position,tab] of state.tabs.slice(0,16).entries()) {
      if (!Array.isArray(tab?.history) || !Number.isInteger(tab.index)) continue;
      const history = tab.history.slice(0,31).map(portablePage);
      if (!history.length || history.some(entry => !entry) || !history[tab.index]) continue;
      const entry = {history,index:tab.index};
      restored.push(entry);
      if (position === state.active) active = entry;
    }
    if (!restored.length) return false;
    const recent = state.recent.slice(0,6)
      .map(path => portablePage({kind:'files',path})?.path).filter(Boolean);
    restore({tabs:restored,current:active || restored[0],recent},false);
    return true;
  }
  function restore(state, focusContent = true) {
    for (const tab of tabs) for (const entry of tab.history) dispose(entry);
    ({tabs,current,recent} = state);
    redraw(false,focusContent);
  }
  return {open, up, link, listFiles, openGraph, page:() => current && page(), navigate,
    recordOpened(path) { recent = [path,...recent.filter(previous => previous !== path)].slice(0,6); },
    detach() { const state = {tabs,current,recent}; tabs = []; recent = []; current = null; return state; },
    restore, snapshot, restoreSnapshot,
    reset() { for (const tab of tabs) for (const entry of tab.history) dispose(entry); tabs = []; recent = []; newTab({kind:'home'}, false); },
    refresh() { if (current) show(page()); }};
}
