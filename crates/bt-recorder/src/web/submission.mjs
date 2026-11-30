// Optional submission metadata belongs to the consuming application, not .bttrace.
export function validateSubmission(value, snapshot) {
  if (!value || typeof value !== 'object' || Array.isArray(value)
      || Object.keys(value).some(k => !['version','trace_snapshot_hash','summary','metadata'].includes(k))
      || value.version !== 1) throw new Error('Unsupported submission metadata.');
  if (value.trace_snapshot_hash !== snapshot) throw new Error('This summary belongs to a different trace snapshot.');
  if (typeof value.summary !== 'string' || !value.summary.trim() || value.summary.length > 100000)
    throw new Error('A submission needs a nonempty natural-language summary (up to 100,000 characters).');
  if (value.metadata !== undefined && (!value.metadata || typeof value.metadata !== 'object' || Array.isArray(value.metadata)))
    throw new Error('Submission metadata must be an object.');
  return value;
}
export function recordedResponse(view) {
  return view.events.filter(e => e.session.depth === 0 && e.entry.kind === 'assistant' && e.origin !== 'inherited_context')
    .sort((a,b) => a.order[1] - b.order[1]).at(-1) || null;
}
// A small safe prose renderer: paragraphs, lists, tables, code and link labels.
// Links in summaries are not followed, and HTML is always text.
export function renderProse(parent, text) {
  parent.replaceChildren();
  const element = (tag, value) => { const n = document.createElement(tag); if (value !== undefined) n.textContent = value; return n; };
  function inline(n, value) {
    const pattern = /`([^`]+)`|\[([^\]]+)\]\(([^)]+)\)|\*\*([^*]+)\*\*/g;
    let cursor = 0;
    for (const match of value.matchAll(pattern)) {
      n.append(document.createTextNode(value.slice(cursor, match.index)));
      if (match[1]) n.append(element('code', match[1]));
      else if (match[4]) n.append(element('strong',match[4]));
      else { const label = element('span', match[2]); label.title = match[3]; n.append(label); }
      cursor = match.index + match[0].length;
    }
    n.append(document.createTextNode(value.slice(cursor)));
  }
  let paragraph = [], list = null, fence = null;
  const flush = () => { if (paragraph.length) { const p = element('p'); inline(p,paragraph.join(' ')); parent.append(p); paragraph = []; } };
  const lines = text.split(/\r?\n/);
  const cells = line => line.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map(s => s.trim());
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const next = lines[index + 1];
    if (fence === null && line.trim().startsWith('|') && next && cells(next).every(s => /^:?-{3,}:?$/.test(s)) && cells(line).length === cells(next).length) {
      flush(); list = null;
      const table = element('table'), head = element('thead'), row = element('tr'), body = element('tbody');
      const header = cells(line);
      for (const value of header) { const cell = element('th'); inline(cell,value); row.append(cell); }
      head.append(row); table.append(head,body); index++;
      while (lines[index + 1]?.trim().startsWith('|') && cells(lines[index + 1]).length === header.length) {
        const row = element('tr');
        for (const value of cells(lines[++index])) { const cell = element('td'); inline(cell,value); row.append(cell); }
        body.append(row);
      }
      const wrapper = element('div'); wrapper.className = 'prose-table'; wrapper.append(table); parent.append(wrapper);
      continue;
    }
    if (line.trimStart().startsWith('```')) {
      flush(); list = null;
      if (fence === null) fence = []; else { parent.append(element('pre',fence.join('\n'))); fence = null; }
    } else if (fence !== null) fence.push(line);
    else if (!line.trim()) { flush(); list = null; }
    else if (/^\s*(?:[-*]|\d+[.)])\s+/.test(line)) {
      flush(); const tag = /^\s*\d/.test(line) ? 'ol' : 'ul';
      if (!list || list.tagName.toLowerCase() !== tag) { list = element(tag); parent.append(list); }
      const li = element('li'); inline(li,line.replace(/^\s*(?:[-*]|\d+[.)])\s+/,'')); list.append(li);
    } else if (/^#{1,6}\s+/.test(line)) {
      flush(); list = null; const heading = element('h3'); inline(heading,line.replace(/^#{1,6}\s+/,'')); parent.append(heading);
    } else { list = null; paragraph.push(line); }
  }
  flush(); if (fence !== null) parent.append(element('pre',fence.join('\n')));
}

// Presentation bounds only: expansion always uses the original, unchanged text.
export function textPreview(text, maxChars = 700, maxLines = 8) {
  let end = Math.min(text.length,maxChars), lines = 1;
  for (let i = 0; i < end; i++) if (text[i] === '\n' && ++lines > maxLines) { end = i; break; }
  // Avoid splitting a UTF-16 surrogate pair at the character boundary.
  if (end > 0 && /[\uD800-\uDBFF]/.test(text[end - 1])) end--;
  return {text:text.slice(0,end) + (end < text.length ? '…' : ''),truncated:end < text.length};
}

// Literal, case-insensitive search. Indices refer to the original text, including
// Unicode whose lowercase form changes length. Queries never become HTML/code.
export function matchRanges(text, query) {
  const term = query.trim();
  if (!term) return [];
  const escaped = term.replace(/[.*+?^${}()|[\]\\]/g,'\\$&');
  return [...text.matchAll(new RegExp(escaped,'giu'))].map(m => [m.index,m.index + m[0].length]);
}
export function searchPreview(text, query, maxChars = 700, maxLines = 8) {
  const preview = textPreview(text,maxChars,maxLines);
  if (!query.trim() || matchRanges(preview.text,query).length) return preview;
  const match = matchRanges(text,query)[0];
  if (!match) return preview;
  const start = Math.max(0,match[0] - 120,text.lastIndexOf('\n',match[0] - 1) + 1);
  const slice = textPreview(text.slice(start),Math.max(maxChars,query.length + 120),maxLines);
  return {text:(start ? '…' : '') + slice.text,truncated:!!start || slice.truncated};
}
export function highlightText(root, query) {
  if (!query.trim()) return;
  const walker = document.createTreeWalker(root,NodeFilter.SHOW_TEXT), nodes = [];
  while (walker.nextNode()) if (!walker.currentNode.parentElement.closest('mark')) nodes.push(walker.currentNode);
  for (const node of nodes) {
    const ranges = matchRanges(node.textContent,query);
    if (!ranges.length) continue;
    const fragment = document.createDocumentFragment(); let offset = 0;
    for (const [start,end] of ranges) {
      fragment.append(document.createTextNode(node.textContent.slice(offset,start)));
      const mark = document.createElement('mark'); mark.textContent = node.textContent.slice(start,end); fragment.append(mark); offset = end;
    }
    fragment.append(document.createTextNode(node.textContent.slice(offset))); node.replaceWith(fragment);
  }
}
