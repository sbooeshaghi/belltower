import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {formatInput,formatOutput,formatFileChange} from '../src/web/tool-format.mjs';
import {filterEvents} from '../src/web/timeline.mjs';
const fixtures = JSON.parse(readFileSync(new URL('./fixtures/tool-display.json',import.meta.url)));
const entry = (title,text,status = null) => ({title,text,status});

test('real Codex commands expose failing exit code and readable output', () => {
  const {call,result} = fixtures.codex_failure;
  assert.equal(formatInput(call).title,'cat rubric.json intervals.py');
  const output = formatOutput(result);
  assert.equal(output.status,'Exit 1'); assert.equal(output.tone,'error');
  assert.match(output.sections[0].text,/cat: intervals.py: No such file or directory\n/);
  assert.ok(!output.sections[0].text.includes('"chunk_id"'));
  assert.equal(call.status,'completed'); // Outer script completion is not success.
});
test('real parallel command results remain separate, with individual outputs', () => {
  const output = formatOutput(fixtures.codex_parallel.result);
  assert.equal(output.status,'3 commands · Exit 0');
  assert.equal(output.sections.length,3);
  assert.match(output.sections[0].label,/python3 -I verify.py Normal · Exit 0/);
  assert.match(output.sections[2].text,/Ran 1 test.*\n\nOK\n/s);
});
test('requested patches and independently reported file changes stay distinct', () => {
  const patch = formatInput(fixtures.codex_patch.call);
  assert.equal(patch.title,'Patch intervals.py');
  assert.equal(patch.sections[0].label,'Patch in script');
  assert.match(patch.sections[0].text,/\n\*\*\* Delete File: intervals.py\n/);
  const change = formatFileChange(fixtures.codex_change_add,'codex');
  assert.equal(change.title,'Add intervals.py'); assert.equal(change.status,'Reported completed');
  assert.match(change.sections.find(s => s.label === 'Recorded content').text,/def merge_intervals/);
  assert.equal(formatFileChange(fixtures.codex_change_add,'claude'),null);
  const event={entry:fixtures.codex_change_delete,session:{session_id:'child',harness:'codex',label:'Child'},origin:'source_record'};
  assert.equal(filterEvents([event]).length,1);
});
test('Claude commands, file reads, writes, and replacements are readable', () => {
  assert.match(formatInput(fixtures.claude_bash.call).title,/^ls -la/);
  assert.equal(formatOutput(fixtures.claude_bash.result).status,'Reported success');
  assert.equal(formatInput(fixtures.claude_read.call).title,'Read rubric.json');
  assert.equal(formatInput(fixtures.claude_write.call).title,'Write probe.py');
  const edit = formatInput(fixtures.claude_edit.call);
  assert.equal(edit.title,'Edit summarize.py');
  assert.equal(edit.sections.find(s => s.label==='Replace').text,'    writer = csv.writer(sys.stdout)');
  assert.match(edit.sections.find(s => s.label==='With').text,/lineterminator/);
  assert.match(formatOutput(fixtures.claude_edit.result).sections[0].text,/updated successfully/);
});
test('web activity identifies the provider and preserves the exact fetched text', () => {
  const url = 'https://example.org/paper', body = 'Methods\n<svg> · Δ\nResults';
  assert.match(formatInput(entry('web_search','{"query":"sequence alignment"}')).title,/sequence alignment/);
  assert.equal(formatInput(entry('web_fetch',JSON.stringify({url}))).title,`Fetch ${url}`);
  const fetched = formatOutput(entry('web_fetch',JSON.stringify({backend:'exa',body,truncated:true,source_url:url})));
  assert.equal(fetched.sections[0].text,'exa');
  assert.equal(fetched.sections[1].label,'Fetched content (truncated)');
  assert.equal(fetched.sections[1].text,body);
  assert.equal(JSON.parse(fetched.sections[2].text).source_url,url);
  const searched = formatOutput(entry('web_search',JSON.stringify({backend:'openai',results:[{url}]})));
  assert.equal(searched.sections[0].text,'openai');
  assert.equal(JSON.parse(searched.sections[1].text).results[0].url,url);
});
test('formatters leave original projection unchanged and preserve unsupported content', () => {
  const before=JSON.stringify(fixtures);
  for (const item of Object.values(fixtures)) {
    if (item.call) { formatInput(item.call); formatOutput(item.result); }
    else formatFileChange(item,'codex');
  }
  assert.equal(JSON.stringify(fixtures),before);
  const unknown=entry('vendor_tool','{"new_format":{"html":"<script>alert(1)</script>"}}');
  assert.equal(formatInput(unknown).sections[0].text,unknown.text);
  assert.equal(formatOutput(entry('tool_result','{"partial":')).sections[0].text,'{"partial":');
  assert.equal(formatOutput(null).status,'No matched result');
});

test('download activity shows the file digest and observed HTTPS hops', () => {
  const url = 'https://papers.example.org/file';
  const saved = {backend:'direct_http', requested_url:url, saved_to:'paper.pdf', bytes:41,
    sha256:'a'.repeat(64), verified_https:[{origin:'https://papers.example.org', status:200, peer_certificate_sha256:'b'.repeat(64)}]};
  const args = entry('web_fetch',JSON.stringify({url,save_to:saved.saved_to}));
  assert.equal(formatInput(args).title,'Download paper.pdf');
  const {sections} = formatOutput(entry('web_fetch',JSON.stringify(saved)));
  assert.equal(sections.find(s => s.label === 'Saved file').text,'paper.pdf · 41 bytes');
  assert.equal(sections.find(s => s.label === 'SHA-256').text,saved.sha256);
  assert.deepEqual(JSON.parse(sections.find(s => s.label === 'Verified HTTPS').text),saved.verified_https);
});
test('scripts are never evaluated; dynamic commands and comments stay source', () => {
  for (const text of [
    'globalThis.executable = true; tools.exec_command({cmd: getCommand()});',
    'tools.exec_command({cmd: "echo " + secret});',
    'tools.exec_command({cmd: `echo ${secret}`});',
    '// tools.exec_command({cmd:"fake"});',
    'const x = /tools.exec_command({cmd:"fake"})/;',
    'const x = "tools.exec_command({cmd:\\"fake\\"})";'
  ]) assert.equal(formatInput(entry('exec',text)).title,'Run script');
  assert.equal(globalThis.executable,undefined);
  const result=formatInput(entry('exec',"tools.exec_command({cmd: 'printf \\'hi\\''});"));
  assert.equal(result.title,"printf 'hi'");
});
test('errors, mixed exit codes and running processes never become success', () => {
  const text=JSON.stringify([{type:'text',text:JSON.stringify({exit_code:0,output:'good'})},{type:'text',text:JSON.stringify({exit_code:2,output:'bad'})}]);
  assert.equal(formatOutput(entry('result',text,'success')).status,'Exit 2');
  assert.equal(formatOutput(entry('result','denied','error')).tone,'error');
  const pending=formatOutput(entry('result',JSON.stringify({output:'still working',session_id:42})));
  assert.equal(pending.status,'Result recorded'); assert.match(pending.sections[0].label,/still running/);
  const escaped=formatOutput(entry('result',JSON.stringify({exit_code:0,output:'literal \\n stays literal'})));
  assert.equal(escaped.sections[0].text,'literal \\n stays literal');
});


test('a web fetch is labeled from its receipt even when the literal requested path was null', () => {
  const url = 'https://example.org/paper';
  const input = entry('web_fetch', JSON.stringify({url,save_to:'null'}));
  const receipt = output => formatOutput(entry('web_fetch', JSON.stringify(output)));
  assert.equal(formatInput(input,receipt({backend:'direct_http',body:'Paper text'})).title,`Fetch ${url}`);
  assert.equal(formatInput(input,receipt({backend:'direct_http',saved_to:'null',bytes:7})).title,'Download null');
  assert.equal(formatInput(input).sections[0].text,input.text);
});
