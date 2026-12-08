// KaTeX 0.19.1 (MIT, katex.LICENSE) renders to browser-native MathML.
// Load it on the first formula. Plain text remains readable during loading.
let mathModule;
function math(parent, source, formula, display, appendText) {
  const node = document.createElement('span');
  appendText(node, source);
  parent.append(node);
  if (formula.length > 16384) return;
  mathModule ??= import('./katex.mjs');
  mathModule.then(({default:katex}) => {
    try {
      katex.render(formula, node, {output:'mathml', displayMode:display, trust:false,
        throwOnError:true, maxExpand:500, maxSize:20});
    } catch { node.replaceChildren(); appendText(node, source); }
  }).catch(() => { mathModule = undefined; });
}

// A small safe prose renderer: paragraphs, lists, tables, code and link labels.
// Links in summaries are not followed, and HTML is always text.
export function renderProse(parent, text, appendText = (node, value) => node.append(document.createTextNode(value)), appendCode = (node, value) => { node.textContent = value; }, query = '') {
  parent.replaceChildren();
  const element = (tag, value) => { const n = document.createElement(tag); if (value !== undefined) n.textContent = value; return n; };
  function inline(n, value) {
    const pattern = /`([^`]+)`|\[([^\]]+)\]\(([^)]+)\)|\*\*([^*]+)\*\*|\\\((.+?)\\\)|\\\[(.+?)\\\]|(?<!\\)\$\$(.+?)(?<!\\)\$\$|(?<![\\$])\$(?![\s$])((?:\\.|[^$\\])+?)(?<!\s)\$(?![\w$])/g;
    let cursor = 0;
    for (const match of value.matchAll(pattern)) {
      appendText(n, value.slice(cursor, match.index));
      if (match[1]) { const code = element('code'); appendCode(code, match[1]); n.append(code); }
      else if (match[4]) { const strong = element('strong'); inline(strong,match[4]); n.append(strong); }
      else if (match[5] || match[6] || match[7] || match[8]) {
        if (query && match[0].toLowerCase().includes(query.toLowerCase())) appendText(n, match[0]);
        else math(n, match[0], match[5] || match[6] || match[7] || match[8], Boolean(match[6] || match[7]), appendText);
      }
      else { const label = element('span', match[2]); label.title = match[3]; n.append(label); }
      cursor = match.index + match[0].length;
    }
    appendText(n, value.slice(cursor));
  }
  let paragraph = [], list = null, fence = null;
  function finishFence() {
    const wrap = element('div'), pre = element('pre'), code = element('code');
    wrap.className = 'code-block';
    if (fence.language) wrap.append(element('small', fence.language));
    appendCode(code, fence.lines.join('\n')); pre.append(code); wrap.append(pre); parent.append(wrap); fence = null;
  }
  const flush = () => { if (paragraph.length) { const p = element('p'); inline(p,paragraph.join(' ')); parent.append(p); paragraph = []; } };
  const lines = text.split('\n');
  let stableLines = 0, stableChildren = 0;
  const cells = line => line.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map(s => s.trim());
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index].replace(/\r$/, '');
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
    const marker = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
    if (fence !== null) {
      if (marker && marker[1][0] === fence.marker[0] && marker[1].length >= fence.marker.length && !marker[2].trim()) finishFence();
      else fence.lines.push(line);
    } else if (marker) {
      flush(); list = null;
      fence = {marker:marker[1], language:marker[2].trim().split(/\s+/)[0], lines:[]};
    }
    else if (!line.trim()) {
      flush(); list = null;
      // Only a received newline can close a block while text is still arriving.
      if (index + 1 < lines.length) {
        stableLines = index + 1;
        stableChildren = parent.childNodes.length;
      }
    }
    else if (/^\s*(?:[-*]|\d+[.)])\s+/.test(line)) {
      flush(); const tag = /^\s*\d/.test(line) ? 'ol' : 'ul';
      if (!list || list.tagName.toLowerCase() !== tag) { list = element(tag); parent.append(list); }
      const li = element('li'); inline(li,line.replace(/^\s*(?:[-*]|\d+[.)])\s+/,'')); list.append(li);
    } else if (/^#{1,6}\s+/.test(line)) {
      flush(); list = null; const heading = element('h3'); inline(heading,line.replace(/^#{1,6}\s+/,'')); parent.append(heading);
    } else { list = null; paragraph.push(line); }
  }
  flush(); if (fence !== null) finishFence();
  let offset = 0;
  for (let i = 0; i < stableLines; i++) offset += lines[i].length + 1;
  return {offset, children:stableChildren};
}

// A reply body belongs to one append-only completion. Keep finalized blocks
// mounted (including rendered math) and reparse only the open Markdown tail.
const streaming = new WeakMap();
export function renderStreamingProse(body, value) {
  const state = streaming.get(body) ?? {offset:0, children:0, length:-1};
  if (state.length === value.length) return;
  const tail = document.createDocumentFragment();
  const stable = renderProse(tail, value.slice(state.offset));
  while (body.childNodes.length > state.children) body.lastChild.remove();
  body.append(tail);
  streaming.set(body, {offset:state.offset + stable.offset, children:state.children + stable.children, length:value.length});
}

// Presentation bounds only: expansion always uses the original, unchanged text.
