// Drive the real account page against the fixture router and fake ORCID issuer.
import assert from 'node:assert/strict';
import {createHash, X509Certificate} from 'node:crypto';
import {readFileSync} from 'node:fs';

const {chromium} = await import(process.env.PLAYWRIGHT_MODULE);
const {url, cert, key} = JSON.parse(readFileSync(0, 'utf8'));
const origin = new URL(url).origin;
const publicKey = new X509Certificate(readFileSync(cert)).publicKey.export({type:'spki', format:'der'});
const pin = createHash('sha256').update(publicKey).digest('base64');
const browser = await chromium.launch({executablePath:process.env.CHROME_EXECUTABLE,
  args:['--ignore-certificate-errors-spki-list=' + pin]});
const page = await browser.newPage({viewport:{width:390,height:780}});
page.setDefaultTimeout(8000);
try {
  await page.route(origin + '/connect/login/keys', async route => {
    const response = await route.fetch({maxRedirects:0});
    const destination = new URL(response.headers().location);
    assert.equal(destination.origin, 'https://orcid.example');
    const callback = new URL('/auth/callback', origin);
    callback.search = new URLSearchParams({state:destination.searchParams.get('state'),code:'first'}).toString();
    await route.fulfill({response, headers:{...response.headers(), location:callback.href}});
  });
  await page.goto(url);
  await page.getByRole('link', {name:'Sign in with ORCID'}).click();
  await page.locator('#settings').waitFor();
  const intent = new URLSearchParams(new URL(url).hash.slice(1));
  assert.equal(await page.locator('#provider').isDisabled(), true);
  assert.equal(await page.locator('#secret').inputValue(), '');
  if (intent.has('cli')) {
    assert.equal(await page.locator('#cli-code code').textContent(), intent.get('cli').slice(0,8));
  } else {
    assert.equal(await page.locator('#host').inputValue(), intent.get('host'));
  }
  if (key) await page.getByLabel('API key', {exact:true}).fill(key);
  else assert.equal(await page.getByLabel('Replace saved key').inputValue(), '');
  await page.locator('#use').click();
  await page.waitForFunction(() => document.querySelector('#settings').hidden || document.querySelector('#error').textContent);
  assert.equal(await page.locator('#error').textContent(), '');
  assert.match(await page.locator('#status').textContent(), /Approved|Key saved on/);
  assert.equal(await page.locator('#secret').inputValue(), '');
} catch (error) {
  const detail = await page.evaluate(() => ({
    path:location.pathname, heading:document.querySelector('h1')?.textContent,
    error:document.querySelector('#error')?.textContent, status:document.querySelector('#status')?.textContent,
  })).catch(() => ({}));
  throw new Error(JSON.stringify(detail), {cause:error});
} finally {
  await browser.close();
}
