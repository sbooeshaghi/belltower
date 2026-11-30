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

export function fileBrowser(show) {
  const tabs = document.getElementById('file-tabs');
  const home = document.getElementById('browse-files');
  const address = document.getElementById('file-address');
  const back = document.getElementById('file-back');
  const forward = document.getElementById('file-forward');
  const opened = new Map();
  let history = [''], position = 0, folder = '';
  const current = () => history[position];
  function draw() {
    const path = current();
    const isFolder = !path || path.endsWith('/');
    if (isFolder) folder = path;
    home.setAttribute('aria-current', String(isFolder));
    for (const [file, tab] of opened) tab.firstChild.setAttribute('aria-current',String(file === path));
    address.value = '/'+path;
    address.title = address.value;
    address.setCustomValidity('');
    back.disabled = position === 0;
    forward.disabled = position === history.length-1;
    show(path,isFolder);
  }
  function open(path) {
    if (path && !path.endsWith('/') && !opened.has(path)) {
      const tab = document.createElement('span');
      tab.className = 'file-tab';
      const label = document.createElement('button');
      label.type = 'button';
      label.textContent = path.split('/').pop();
      label.title = path;
      label.onclick = () => open(path);
      const close = document.createElement('button');
      close.type = 'button';
      close.textContent = '×';
      close.setAttribute('aria-label','Close '+path);
      close.onclick = () => {
        opened.delete(path);
        tab.remove();
        const previous = history.slice(0,position+1).filter(p => p !== path);
        history = previous.concat(history.slice(position+1).filter(p => p !== path));
        position = previous.length-1;
        draw();
        (opened.get(current())?.firstChild || home).focus();
      };
      tab.append(label,close);
      tabs.append(tab);
      opened.set(path,tab);
    }
    if (path !== current()) {
      history.splice(++position,Infinity,path);
    }
    draw();
    const selected = opened.get(path)?.firstChild || home;
    if (path && !path.endsWith('/')) selected.focus({preventScroll:true});
    selected.scrollIntoView({block:'nearest',inline:'nearest'});
  }
  back.onclick = () => { if (position > 0) { position--; draw(); } };
  forward.onclick = () => { if (position+1 < history.length) { position++; draw(); } };
  home.onclick = () => open(folder);
  address.addEventListener('input',() => address.setCustomValidity(''));
  address.form.onsubmit = event => {
    event.preventDefault();
    try {
      const path = workspacePath(address.value);
      const folderMatch = [...address.list.options].some(option => option.value === '/'+path+'/');
      open(folderMatch ? path+'/' : path);
    }
    catch (error) { address.setCustomValidity(error.message); address.reportValidity(); }
  };
  return {open, browse:() => open(folder), reset() {
    for (const tab of opened.values()) tab.remove();
    opened.clear();
    folder = ''; history = ['']; position = 0;
    draw();
  }};
}
