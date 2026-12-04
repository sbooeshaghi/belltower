// Display projections only. Never run a script, follow a path, or change evidence.
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const parse = text => { try { return JSON.parse(text); } catch { return null; } };
const shortPath = path => path.split(/[\\/]/).filter(Boolean).at(-1) || path;
const section = (label, text, style = 'code') => ({label,text:String(text),style});
const nameOf = name => name.split('.').at(-1);

// Read string literals, skipping comments and rejecting interpolated templates.
// This is deliberately not an evaluator: dynamic expressions stay as source code.
function literals(source) {
  const found = [], mask = source.split('');
  let i = 0;
  while (i < source.length) {
    const start = i, quote = source[i];
    if (source.startsWith('//',i) || source.startsWith('/*',i)) {
      const line = source[i + 1] === '/';
      const end = source.indexOf(line ? '\n' : '*/',i + 2);
      i = end < 0 ? source.length : end + (line ? 0 : 2);
      mask.fill(' ',start,i); continue;
    }
    if (!['"',"'",'`'].includes(quote)) { i++; continue; }
    i++; let value = '', valid = true, closed = false;
    while (i < source.length) {
      let c = source[i++];
      if (c === quote) { closed = true; break; }
      if (quote === '`' && c === '$' && source[i] === '{') valid = false;
      if (c === '\\') {
        c = source[i++];
        const escapes = {n:'\n',r:'\r',t:'\t',b:'\b',f:'\f',v:'\v','\\':'\\',"'":"'",'"':'"','`':'`'};
        if (Object.hasOwn(escapes,c)) value += escapes[c];
        else if (c === 'u' || c === 'x') {
          const size = c === 'u' ? 4 : 2, digits = source.slice(i,i + size);
          if (new RegExp(`^[0-9a-fA-F]{${size}}$`).test(digits)) { value += String.fromCharCode(parseInt(digits,16)); i += size; }
          else valid = false;
        } else if (c !== '\n') valid = false;
      } else value += c;
    }
    mask.fill(' ',start,i);
    if (valid && closed) found.push({start,end:i,value});
  }
  return {found,mask:mask.join('')};
}
function patchSections(patch) {
  const paths = [...patch.matchAll(/^\*\*\* (Add|Update|Delete) File: (.+)$/gm)];
  if (!patch.startsWith('*** Begin Patch') || !paths.length) return null;
  return {title:`Patch ${paths.map(m => shortPath(m[2])).join(', ')}`,sections:[section('Requested patch',patch,'diff')]};
}
export function formatInput(entry, result = null) {
  const text = entry.text || '', input = parse(text), name = nameOf(entry.title || 'Tool');
  if (object(input)) {
    if (name === 'web_search' && typeof input.query === 'string') return {title:`Search the web · ${input.query}`,sections:[section('Request',text)]};
    if (name === 'web_fetch' && typeof input.url === 'string') {
      const path = result?.webFetch ? result.webFetch.savedTo : input.save_to === 'null' ? null : input.save_to;
      return {title:typeof path === 'string' ? `Download ${path}` : `Fetch ${input.url}`,sections:[section('Request',text)]};
    }
    if (['Bash','exec_command','shell','shell_command'].includes(name)) {
      const cmd = typeof input.command === 'string' ? input.command : typeof input.cmd === 'string' ? input.cmd : null;
      if (cmd !== null) return {title:cmd,sections:[section('Command',cmd),...(typeof input.workdir === 'string' ? [section('Working directory',input.workdir)] : [])]};
    }
    if (['Read','Write','Edit'].includes(name) && typeof input.file_path === 'string') {
      const sections = [section('File',input.file_path)];
      if (name === 'Write' && typeof input.content === 'string') sections.push(section('Requested content',input.content));
      if (name === 'Edit') {
        if (typeof input.old_string === 'string') sections.push(section('Replace',input.old_string,'removed'));
        if (typeof input.new_string === 'string') sections.push(section('With',input.new_string,'added'));
        if (input.replace_all === true) sections.push(section('Scope','All matching occurrences','text'));
      }
      if (name === 'Read') for (const key of ['offset','limit']) if (input[key] !== undefined) sections.push(section(key,input[key],'text'));
      return {title:`${name} ${shortPath(input.file_path)}`,sections};
    }
    if (['Agent','Task','spawn_agent'].includes(name)) return {title:`Delegate · ${input.description || input.task_name || name}`,sections:[section('Task',input.prompt || input.message || text,'text')]};
    if (name === 'apply_patch') {
      const patch = patchSections(input.patch || input.input || ''); if (patch) return patch;
    }
  }
  if (name === 'apply_patch') { const patch = patchSections(text); if (patch) return patch; }
  if (name === 'exec') {
    const {found,mask} = literals(text);
    const commands = found.filter(s => !mask.includes('/') && /\bexec_command\s*\(\s*\{\s*(?:cmd|command)\s*:\s*$/.test(mask.slice(0,s.start)) && /^[\s]*[,})\]]/.test(mask.slice(s.end))).map(s => s.value);
    const patch = found.map(s => patchSections(s.value)).find(Boolean);
    if (patch && /\bapply_patch\s*\(/.test(mask)) return {...patch,sections:patch.sections.map(s => ({...s,label:'Patch in script'}))};
    if (commands.length) return {title:commands.join(' · '),sections:commands.map(cmd => section('Command in script',cmd))};
    return {title:'Run script',sections:[section('Script',text)]};
  }
  return {title:entry.title || 'Tool',sections:[section('Input',text || '(Empty input)')]};
}

export function formatOutput(entry) {
  if (!entry) return {sections:[],status:'No matched result',tone:'unknown'};
  const sections = [], codes = [];
  let webFetch;
  let failed = ['error','failed','failure','cancelled','interrupted'].includes(entry.status);
  function output(value, label = 'Output', depth = 0) {
    if (depth > 5) { sections.push(section(label,typeof value === 'string' ? value : JSON.stringify(value,null,2))); return; }
    if (typeof value === 'string') {
      const decoded = parse(value);
      if (object(decoded) || Array.isArray(decoded)) { output(decoded,label,depth + 1); return; }
      sections.push(section(label,value || '(Empty output)')); return;
    }
    if (Array.isArray(value)) {
      value.forEach(part => {
        if (object(part) && ['input_text','text','output_text'].includes(part.type) && typeof part.text === 'string') {
          // Transport banner is still retained verbatim behind the evidence link.
          if (value.length > 1 && /^Script completed\nWall time [\d.]+ seconds\nOutput:\n$/.test(part.text)) return;
          output(part.text,label,depth + 1);
        } else output(part,label,depth + 1);
      }); return;
    }
    if (object(value)) {
      const tool = nameOf(entry.title || '');
      if (['web_search','web_fetch'].includes(tool) && typeof value.backend === 'string') {
        const {backend,body,...details} = value;
        sections.push(section('Provider',backend,'text'));
        if (tool === 'web_fetch' && typeof details.saved_to === 'string') {
          webFetch = {savedTo:details.saved_to};
          sections.push(section('Saved file',`${details.saved_to} · ${details.bytes} bytes`,'text'));
          sections.push(section('SHA-256',details.sha256));
          sections.push(section('Verified HTTPS',JSON.stringify(details.verified_https,null,2)));
        } else if (tool === 'web_fetch' && typeof body === 'string') {
          webFetch = {savedTo:null};
          sections.push(section(details.truncated ? 'Fetched content (truncated)' : 'Fetched content',body,'text'));
          sections.push(section('Retrieval details',JSON.stringify(details,null,2)));
        } else {
          sections.push(section(Array.isArray(details.results) ? 'Search results' : label,JSON.stringify(details,null,2)));
        }
        return;
      }
      if (typeof value.command === 'string') label = value.command;
      if (object(value.result) && ['fulfilled','rejected'].includes(value.result.status)) {
        if (value.result.status === 'rejected') { failed = true; output(value.result.reason ?? value.result,label,depth + 1); }
        else output(value.result.value,label,depth + 1);
        return;
      }
      if (typeof value.output === 'string' && (Number.isInteger(value.exit_code) || 'chunk_id' in value || 'session_id' in value)) {
        if (Number.isInteger(value.exit_code)) codes.push(value.exit_code);
        const suffix = Number.isInteger(value.exit_code) ? ` · Exit ${value.exit_code}` : value.session_id ? ' · Process still running' : '';
        sections.push(section(label + suffix,value.output || '(No output)'));
        return;
      }
      if (typeof value.stdout === 'string' || typeof value.stderr === 'string') {
        if (Number.isInteger(value.exit_code)) codes.push(value.exit_code);
        for (const key of ['stdout','stderr']) if (typeof value[key] === 'string' && value[key]) sections.push(section(key,value[key]));
        return;
      }
    }
    sections.push(section(label,JSON.stringify(value,null,2)));
  }
  output(entry.text || '');
  const nonzero = codes.find(code => code !== 0);
  const status = nonzero !== undefined ? `Exit ${nonzero}` : failed ? `Reported ${entry.status || 'error'}` : codes.length ? (codes.length > 1 ? `${codes.length} commands · Exit 0` : 'Exit 0') : entry.status === 'success' ? 'Reported success' : 'Result recorded';
  return {sections,status,...(webFetch && {webFetch}),tone:nonzero !== undefined || failed ? 'error' : codes.length || entry.status === 'success' ? 'ok' : 'neutral'};
}

// A separate observed record, not a timing-based association with a tool call.
export function formatFileChange(entry, harness) {
  if (harness !== 'codex' || entry.kind !== 'unknown' || entry.title !== 'item_completed') return null;
  const item = parse(entry.text)?.item;
  if (!object(item) || item.type !== 'FileChange' || !object(item.changes) || !Object.keys(item.changes).length) return null;
  const sections = [], names = [];
  for (const [path,change] of Object.entries(item.changes)) {
    if (!object(change) || !['add','delete','update'].includes(change.type)) return null;
    const verb = {add:'Add',delete:'Delete',update:'Update'}[change.type];
    names.push(`${verb} ${shortPath(path)}`);
    sections.push(section('File',path));
    if (typeof change.move_path === 'string') sections.push(section('Move to',change.move_path));
    if (typeof change.diff === 'string') sections.push(section('Recorded diff',change.diff,'diff'));
    if (typeof change.content === 'string') sections.push(section(change.type === 'delete' ? 'Removed content' : 'Recorded content',change.content,change.type === 'delete' ? 'removed' : 'added'));
  }
  for (const key of ['stdout','stderr']) if (typeof item[key] === 'string' && item[key]) sections.push(section(key,item[key]));
  return {title:names.join(' · '),sections,status:`Reported ${item.status || 'change'}`,tone:item.status === 'failed' ? 'error' : 'neutral'};
}
