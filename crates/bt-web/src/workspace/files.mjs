// A bounded view over the original bytes. Browser decoders own media rendering.
const maxRows = 200, maxColumns = 80, textLimit = 256 * 1024;
const media = {
  svg:'image/svg+xml', png:'image/png', jpg:'image/jpeg', jpeg:'image/jpeg', gif:'image/gif', webp:'image/webp', avif:'image/avif', bmp:'image/bmp',
  mp3:'audio/mpeg', wav:'audio/wav', ogg:'audio/ogg', mp4:'video/mp4', webm:'video/webm', pdf:'application/pdf'
};

export function delimited(text, separator, complete = true) {
  const rows = [];
  let row = [], field = '', quoted = false, clipped = false;
  const finishField = () => { if (row.length < maxColumns) row.push(field); else clipped = true; field = ''; };
  const finishRow = () => { finishField(); rows.push(row); row = []; };
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted && c === '"' && text[i+1] === '"') { field += '"'; i++; }
    else if (c === '"' && (quoted || !field)) quoted = !quoted;
    else if (!quoted && c === separator) finishField();
    else if (!quoted && (c === '\r' || c === '\n')) {
      if (c === '\r' && text[i+1] === '\n') i++;
      finishRow();
      if (rows.length === maxRows + 1) return {rows, clipped:clipped || i+1 < text.length || !complete};
    } else field += c;
  }
  if (complete && (row.length || field || text.endsWith('"'))) finishRow();
  return {rows, clipped:clipped || !complete};
}

function node(tag, text) {
  const item = document.createElement(tag);
  if (text !== undefined) item.textContent = text;
  return item;
}

// SVG is an image in an opaque data URL. The original download stays binary.
function svgImage(blob) {
  return new Promise((resolve,reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob.slice(0,blob.size,'image/svg+xml'));
  });
}

export async function fileView(path, blob, size) {
  const ext = path.split('.').pop().toLowerCase(), mime = media[ext];
  const full = blob.size === size, fragment = document.createDocumentFragment();
  const url = full ? URL.createObjectURL(blob.slice(0,blob.size,(ext === 'svg' ? null : mime) || 'application/octet-stream')) : null;
  let caption = '';
  if (!size) fragment.append(node('p','Empty file'));
  else if (mime && full && (ext !== 'pdf' || navigator.pdfViewerEnabled)) {
    const tag = mime.startsWith('image/') ? 'img' : ext === 'pdf' ? 'iframe' : mime.split('/')[0];
    const item = node(tag);
    item.src = ext === 'svg' ? await svgImage(blob) : url;
    if (tag === 'img') item.alt = path;
    else if (tag === 'iframe') item.title = path;
    else item.controls = true;
    fragment.append(item);
  } else {
    const bytes = new Uint8Array(await blob.slice(0,textLimit).arrayBuffer());
    const complete = full && bytes.length === blob.size;
    let text;
    if (!bytes.includes(0) && !mime) {
      try { text = new TextDecoder('utf-8',{fatal:true}).decode(bytes,{stream:!complete}); } catch {}
    }
    if (text === undefined) fragment.append(node('p',full ? 'No inline preview for this file.' : 'File exceeds the 8 MiB preview limit.'));
    else if (ext === 'csv' || ext === 'tsv') {
      const {rows,clipped} = delimited(text,ext === 'csv' ? ',' : '\t',complete);
      if (rows.length) {
        const table = node('table'), head = table.createTHead().insertRow(), body = table.createTBody();
        table.setAttribute('aria-label',path);
        for (const value of rows[0]) {const th = node('th',value); th.scope = 'col'; head.append(th);}
        for (const values of rows.slice(1)) {
          const tr = body.insertRow();
          for (const value of values) tr.insertCell().textContent = value;
        }
        fragment.append(table);
      } else fragment.append(node('pre',text));
      if (clipped) caption = 'Partial preview';
    } else {
      fragment.append(node('pre',text));
      if (!complete) caption = 'Partial preview';
    }
  }
  return {fragment,url,caption};
}

// Each expanded folder owns its listing. Opening a sibling leaves it in place.
export function treeEntries(list, names, prefix, {open, children, download, report}, expanded) {
  const controls = {open, children, download, report};
  for (const name of names) {
    const folder = name.endsWith('/');
    const path = prefix + (folder ? name.slice(0,-1) : name);
    const item = node('li'), line = node('div'), toggle = node('button'), save = node('button','↓');
    line.className = 'tree-row'; toggle.className = 'file-link'; save.className = 'file-save';
    toggle.type = save.type = 'button';
    const icon = node('span',folder ? '▸' : '·');
    icon.setAttribute('aria-hidden','true');
    toggle.append(icon,node('span',folder ? name.slice(0,-1) : name));
    toggle.title = path; save.title = 'Download ' + path + (folder ? ' as ZIP' : '');
    save.setAttribute('aria-label',save.title);
    save.onclick = () => download(path,folder).catch(report);
    line.append(toggle, save); item.append(line); list.append(item);
    if (!folder) { toggle.onclick = () => open(path); continue; }
    const branch = node('ul'); branch.hidden = true; item.append(branch);
    toggle.setAttribute('aria-expanded','false');
    let generation = 0;
    async function populate(after = '') {
      const current = ++generation;
      try {
        const {entries,more} = await children(path,after);
        if (current !== generation || !branch.isConnected || branch.hidden) return;
        if (!after) branch.replaceChildren();
        treeEntries(branch,entries,path+'/',controls,expanded);
        if (more) {
          const li = node('li'), next = node('button','More files');
          next.type = 'button'; next.className = 'text-button';
          next.onclick = async () => { next.disabled = true; if (await populate(entries.at(-1))) li.remove(); else next.disabled = false; };
          li.append(next); branch.append(li);
        }
        if (!entries.length && !after) branch.append(node('li','Empty folder'));
        return true;
      } catch (error) { if (current === generation) report(error); return false; }
    }
    const setOpen = on => {
      generation++;
      branch.hidden = !on; toggle.setAttribute('aria-expanded',String(on)); icon.textContent = on ? '▾' : '▸';
      if (on) { expanded.add(path); void populate(); } else { expanded.delete(path); branch.replaceChildren(); }
    };
    toggle.onclick = () => setOpen(branch.hidden);
    if (expanded.has(path)) setOpen(true);
  }
}
