// Run through `make ui-preview` to use the disposable HTTPS account fixture.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {mkdir, mkdtemp, readFile, realpath, rm, writeFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import {fileURLToPath} from 'node:url';

const args = process.argv.slice(2);
assert.ok(!args.length || (args.length === 1 && args[0] === '--check'), 'Usage: make ui-preview [PREVIEW_ARGS=--check]');
const check = args.includes('--check');
const {BT_SERVER_BIN, BELLTOWER_ACCOUNT_ORIGIN, BELLTOWER_ACCOUNT_CA_FILE, BELLTOWER_ACCOUNT_DIR} = process.env;
assert.ok(BT_SERVER_BIN && BELLTOWER_ACCOUNT_CA_FILE && BELLTOWER_ACCOUNT_DIR
  && /^https:\/\/127\.0\.0\.1:\d+$/.test(BELLTOWER_ACCOUNT_ORIGIN), 'Run with the loopback account fixture');
const {chromium} = await import(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assets = fileURLToPath(new URL('../../crates/bt-web/src/workspace/', import.meta.url));
const data = fileURLToPath(new URL('../../data/', import.meta.url));
const tmp = await realpath(await mkdtemp(join(tmpdir(), 'belltower-ui-preview-')));
const project = join(tmp, 'Assay');
const model = 'gpt-5.4';
const reply = 'Preview reply. The sample contains three measurements.';
const title = 'Preview measurements';
let turns = 0, titles = 0;
const provider = createServer(async (request, response) => {
  if (request.method === 'GET' && request.url === '/v1/models') {
    response.writeHead(200, {'Content-Type': 'application/json'});
    return response.end(JSON.stringify({data: [{id: model, object: 'model'}]}));
  }
  if (request.method !== 'POST' || request.url !== '/v1/chat/completions') {
    return response.writeHead(404).end();
  }
  const buffers = [];
  for await (const chunk of request) buffers.push(chunk);
  const body = JSON.parse(Buffer.concat(buffers));
  const suggesting = body.messages[0]?.content?.includes('short chat title');
  if (suggesting) titles++; else turns++;
  response.writeHead(200, {'Content-Type': 'text/event-stream'});
  const chunk = {id: 'ui-preview', object: 'chat.completion.chunk', created: 1, model,
    choices: [{index: 0, delta: {role: 'assistant', content: suggesting ? title : reply}, finish_reason: 'stop'}]};
  response.end(`data: ${JSON.stringify(chunk)}\n\ndata: [DONE]\n\n`);
});

const stop = new AbortController();
let child, exited, browser;
function interrupt() {
  stop.abort();
  child?.stdin.end();
  void browser?.close();
}
process.once('SIGINT', interrupt);
process.once('SIGTERM', interrupt);

try {
  await once(provider.listen(0, '127.0.0.1'), 'listening');
  await mkdir(project);
  await writeFile(join(project, 'measurements.csv'), 'sample,absorbance\nA,0.42\nB,0.55\nC,0.68\n');
  await writeFile(join(tmp, 'config.toml'), `[connections.openai]\nbase_url = "http://127.0.0.1:${provider.address().port}/v1"\ndefault_model = "${model}"\n`);
  stop.signal.throwIfAborted();

  child = spawn(resolve(BT_SERVER_BIN), ['--desktop', '--database', join(tmp, 'personal.sqlite')], {
    cwd: project,
    env: {PATH: process.env.PATH, TMPDIR: tmp, HOME: tmp, USERPROFILE: tmp,
      BELLTOWER_ACCOUNT_ORIGIN, BELLTOWER_ACCOUNT_CA_FILE, BELLTOWER_ACCOUNT_DIR,
      BELLTOWER_AUTH_STORE: 'file', BELLTOWER_CONFIG_DIR: tmp,
      BELLTOWER_DATA_DIR: data, BELLTOWER_SERVICE_CONFIG: '1',
      BELLTOWER_TRUSTED_NATIVE: '1', OPENAI_API_KEY: 'ui-preview-model-key'},
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  exited = once(child, 'close');
  const lines = createInterface({input: child.stdout});
  const [line] = await Promise.race([
    once(lines, 'line', {signal: AbortSignal.timeout(15_000)}),
    exited.then(([code]) => { throw new Error(`Private preview server exited (${code})`); }),
  ]);
  const {port, secret} = JSON.parse(line);
  const base = `http://127.0.0.1:${port}`;

  browser = await chromium.launch({headless: check, handleSIGINT: false, handleSIGTERM: false,
    ...(process.env.CHROME_EXECUTABLE ? {executablePath: process.env.CHROME_EXECUTABLE} : {channel: 'chrome'})});
  stop.signal.throwIfAborted();
  const page = await browser.newPage({viewport: null});
  const closed = once(page, 'close');
  const errors = [];
  page.on('pageerror', error => { errors.push(error.message); console.error(error.message); });
  const asset = path => path === '/workspace' ? 'index.html' : path === '/workspace.css' ? 'style.css'
    : /^\/workspace\/[a-z0-9-]+\.(css|mjs)$/.test(path) ? path.split('/').pop() : undefined;
  let launching = true;
  await page.route(url => url.origin === base && Boolean(asset(url.pathname)), async route => {
    const path = new URL(route.request().url()).pathname;
    if (route.request().method() !== 'GET') return route.continue();
    const launch = path === '/workspace' && launching;
    if (launch) launching = false;
    const headers = await route.request().allHeaders();
    if (launch) headers['x-belltower-launch'] = secret;
    // Keep the host's authorization, cookie and CSP. Only replace successful static responses.
    const response = await route.fetch({headers, maxRedirects: 0});
    try {
      if (!response.ok()) return await route.fulfill({response});
      const body = await readFile(join(assets, asset(path)));
      const refreshed = response.headers();
      delete refreshed['content-length'];
      await route.fulfill({response, headers: refreshed, body});
    } finally {
      await response.dispose();
    }
  });

  await page.goto(`${base}/workspace#new-chat`, {waitUntil: 'domcontentloaded'});
  const input = page.locator('#draft-input');
  await input.waitFor();
  console.log('Preview ready. Save HTML, CSS or JavaScript and reload Chrome. Close the tab to discard the fixture.');

  if (check) {
    await input.fill('Summarize the preview measurements');
    await input.press('Enter');
    const message = page.getByText(reply, {exact: true}).first();
    await message.waitFor({timeout: 10_000});
    await page.waitForFunction(name => document.getElementById('title').textContent === name &&
      document.querySelector('#chats .chat-item')?.textContent === name, title, {timeout:10_000});
    const start = performance.now();
    await page.reload({waitUntil: 'domcontentloaded'});
    await message.waitFor({timeout: 10_000});
    assert.equal(turns, 1, 'Reload should show the committed reply without another agent turn');
    assert.equal(titles, 1, 'The title gets one model call, including after reload');
    assert.equal(await page.locator('#title').textContent(), title);
    assert.deepEqual(errors, []);
    console.log(`Chat and reload passed (${Math.round(performance.now() - start)} ms to restore the reply).`);
  } else {
    await closed;
  }
} catch (error) {
  if (!stop.signal.aborted) throw error;
} finally {
  await browser?.close();
  child?.stdin.end();
  if (exited) {
    const kill = setTimeout(() => child.kill(), 5000);
    try { await exited; } finally { clearTimeout(kill); }
  }
  provider.close();
  await rm(tmp, {recursive: true, force: true});
}
