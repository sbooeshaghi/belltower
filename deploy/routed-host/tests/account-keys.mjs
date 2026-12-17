// Drive the real account page against the fixture router and fake ORCID issuer.
import assert from 'node:assert/strict';
import {createHash, X509Certificate} from 'node:crypto';
import {readFileSync} from 'node:fs';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE);
const {url, cert} = JSON.parse(readFileSync(0, 'utf8'));
const origin = new URL(url).origin;
const publicKey = new X509Certificate(readFileSync(cert)).publicKey.export({type:'spki', format:'der'});
const pin = createHash('sha256').update(publicKey).digest('base64');
const browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE,
  args:['--ignore-certificate-errors-spki-list=' + pin]});
const context = await browser.newContext({viewport:{width:390,height:780}});
const page = await context.newPage();
page.setDefaultTimeout(8000);
try {
  // A visitor can get the installer or open an invitation before signing in.
  await page.goto(origin+'/');
  await page.getByRole('heading',{name:'Belltower',exact:true}).waitFor();
  assert.equal(await page.getByRole('heading',{name:'Your hosts'}).count(),0);
  assert.equal(await page.getByRole('link',{name:'Sign in with ORCID'}).getAttribute('href'),'/connect/login/account');
  const link = page.getByLabel('Invitation or chat link');
  assert.equal(await link.isVisible(),false);
  await page.getByText('Join with a link').click();
  await link.fill('https://another.example/connect/'+'a'.repeat(64)+'/workspace');
  await link.press('Enter');
  await page.getByText(/Use an invitation or chat link/).waitFor();
  assert.equal(page.url(),origin+'/');
  await page.getByText('Set up a Linux host').click();
  await page.getByRole('heading',{name:'Install on Linux'}).waitFor();
  await page.waitForLoadState('load');
  assert.ok(await page.locator('.platforms').evaluate(node => node.getBoundingClientRect().top >= 0));
  assert.ok(await page.locator('pre').evaluate(node => node.scrollWidth <= node.clientWidth));
  const commands = 'curl -fsSL https://opensci.chat/install.sh | sh\n"$HOME/.local/bin/belltower"';
  await page.evaluate(() => Object.defineProperty(navigator,'clipboard',{value:{
    writeText(text) { window.copied = text; }
  }}));
  const copy = page.getByRole('button',{name:'Copy commands'});
  await copy.click();
  assert.equal(await page.evaluate(() => window.copied),commands);
  await page.evaluate(() => { navigator.clipboard.writeText = () => Promise.reject(Error()); });
  await copy.click();
  await page.getByText(/Use Copy on your device/).waitFor();
  assert.equal(await page.evaluate(() => getSelection().toString()),commands);
  for (const name of ['Mac app','Mac CLI','Windows','Linux']) {
    const platform = page.getByRole('link',{name,exact:true});
    await platform.click();
    await page.locator('nav a[aria-current]').filter({hasText:name}).waitFor();
    assert.equal(await page.locator('main section:visible').count(),1);
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  }
  await page.goBack();
  await page.getByRole('heading',{name:'Windows command line'}).waitFor();
  await page.goto(origin+'/download/#cli');
  assert.notEqual(await page.locator('nav a[aria-current]').getAttribute('href'),'#mac');
  await page.goto(origin+'/download/#agent');
  await page.getByText('Ubuntu host',{exact:true}).waitFor();
  await page.getByRole('link',{name:'Join with a link'}).click();
  await page.waitForFunction(() => document.activeElement.id === 'link');
  await page.goto(origin+'/connect/keys');
  assert.equal(await page.getByRole('link',{name:'Sign in with ORCID'}).getAttribute('href'),'/connect/login/keys');

  await page.route(origin + '/connect/login/device', async route => {
    const response = await route.fetch({maxRedirects:0});
    const destination = new URL(response.headers().location);
    assert.equal(destination.origin, 'https://orcid.example');
    const callback = new URL('/auth/callback', origin);
    callback.search = new URLSearchParams({state:destination.searchParams.get('state'),code:'first'}).toString();
    await route.fulfill({response, headers:{...response.headers(), location:callback.href}});
  });
  await page.goto(url);
  await page.locator('#confirm').waitFor();
  assert.equal(await page.locator('#check').textContent(),new URL(url).hash.slice(1,5)+'-'+new URL(url).hash.slice(5));
  assert.equal(new URL(page.url()).hash,'');
  // Headless users type or paste this code. An incomplete code can be fixed
  // in place, without consuming a confirmation attempt or losing sign-in.
  await page.goto(origin+'/connect/device');
  const input = page.locator('#code');
  await input.waitFor();
  let attempts = 0;
  page.on('request',request => { if (request.url() === origin+'/connect/device/confirm') attempts++; });
  const complete = new URL(url).hash.slice(1);
  await input.fill(complete.slice(0,4)+'-'+complete.slice(4,7));
  await page.getByRole('button',{name:'Continue'}).click();
  await page.getByText(/One character is missing/).waitFor();
  assert.equal(attempts,0);
  assert.equal(await input.getAttribute('aria-invalid'),'true');
  await input.fill('I0O1-ABCD');
  await input.press('Enter');
  await page.getByText(/Enter both groups of four/).waitFor();
  assert.equal(attempts,0);
  await input.fill('  '+complete.slice(0,4).toLowerCase()+'–'+complete.slice(4)+' ');
  await input.press('Enter');
  await page.locator('#confirm').waitFor();
  assert.equal(attempts,1);
  assert.equal(await page.locator('#error').textContent(),'');
  await page.locator('#allow').click();
  await page.getByText('Approved. Return to Belltower.').waitFor();
  // Desktop clients poll for approval. Wait for the installation to be issued.
  for (let i=0; i<20; ++i) {
    await page.goto(origin+'/connect/keys');
    await page.locator('#devices').waitFor();
    if (await page.locator('#installations button').count()) break;
    await new Promise(resolve=>setTimeout(resolve,250));
  }
  assert.equal(await page.locator('#secret').inputValue(),'');
  assert.equal(await page.locator('#installations button').count(),1);
  await page.goto(origin+'/connect/account');
  const account = page.locator('#account-tools');
  await account.locator('summary').click();
  await account.locator('#installations button').waitFor();
  assert.equal(page.url(),origin+'/connect/account');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  // Another installation can save a key while Hosts is open. Reopen in place.
  const toggle = account.locator('summary');
  await toggle.click();
  assert.ok(await page.evaluate(async () => {
    const {subject} = await (await fetch('/connect/keys/list')).json();
    const target = {kind:'search',id:'exa',provider:'exa',endpoint:'https://api.exa.ai'};
    return (await fetch('/connect/keys/save',{method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({subject,target,key:'disposable-test-key'})})).ok;
  }));
  await toggle.click();
  const row = account.getByRole('row').filter({hasText:'exa'}).filter({hasText:'Web search'});
  const replace = row.getByRole('button',{name:'Replace key'});
  await replace.click();
  await page.locator('#secret').fill('replace-me');
  await toggle.click();
  await page.waitForFunction(() => !document.getElementById('secret').value);
  await toggle.click();
  await replace.click();
  await page.locator('#secret').fill('updated-test-key');
  await page.locator('#save').click();
  await page.locator('#status, #keys-error').filter({hasText:/./}).first().waitFor();
  assert.equal(await page.locator('#keys-error').textContent(),'');
  assert.equal(await page.locator('#status').textContent(),'Changes saved.');
  assert.equal(await page.locator('#secret').inputValue(),'');
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),true);
  page.once('dialog', dialog => dialog.accept());
  await row.getByRole('button',{name:'Remove'}).click();
  await page.getByText(/No saved keys/).waitFor();
  assert.equal(page.url(),origin+'/connect/account');
  await toggle.click();
  assert.ok(await page.evaluate(async () => {
    const {subject} = await (await fetch('/connect/keys/list')).json();
    const target = {kind:'search',id:'exa',provider:'exa',endpoint:'https://api.exa.ai'};
    return (await fetch('/connect/keys/save',{method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({subject,target,key:'disposable-test-key'})})).ok;
  }));
  await toggle.click();
  await replace.click();
  await page.locator('#secret').fill('unsubmitted-key');
  let hold, release, outage = false;
  const stale = new Promise(resolve => { hold = resolve; });
  const delayedReply = new Promise(resolve => { release = resolve; });
  const directoryPath = origin+'/connect/desktop/account';
  await page.route(directoryPath, async route => {
    if (outage) return route.abort();
    if (!hold) return route.continue();
    const ready = hold;
    hold = null;
    const response = await route.fetch();
    ready();
    await delayedReply;
    await route.fulfill({response});
  });
  try {
    const other = await context.newPage();
    await other.route(origin+'/connect/login/account', async route => {
      const response = await route.fetch({maxRedirects:0});
      const destination = new URL(response.headers().location);
      const callback = new URL('/auth/callback',origin);
      callback.search = new URLSearchParams({state:destination.searchParams.get('state'),code:'second'});
      await route.fulfill({response,headers:{...response.headers(),location:callback.href}});
    });
    await page.bringToFront();
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await stale;
    outage = true;
    await other.goto(origin+'/connect/login/account');
    await other.locator('#name').filter({hasText:'Lin'}).waitFor();
    await page.bringToFront();
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await page.locator('#host-error').waitFor();
    assert.equal(await page.locator('#name').textContent(),'');
    assert.equal(await account.isVisible(),false);
    assert.equal(await page.locator('#secret').inputValue(),'');
    assert.equal(await page.locator('#installations button').count(),0);
    const previousReply = page.waitForResponse(directoryPath);
    release();
    await previousReply;
    assert.equal(await page.locator('#name').textContent(),'');
    outage = false;
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await page.locator('#name').filter({hasText:'Lin'}).waitFor();
    await account.locator('summary').click();
    await page.getByText('No active installations.').waitFor();
    assert.equal(await row.count(),0);
    await other.close();
  } finally { release(); }
  const logout = page.waitForResponse(r=>new URL(r.url()).pathname === '/connect/logout');
  await page.locator('#logout button').click();
  assert.equal((await logout).status(),200);
  await page.locator('#signin').waitFor();
  assert.equal(page.url(),origin+'/connect/account');
  assert.equal(await account.isVisible(),false);
} finally {
  await browser.close();
}
