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
const page = await browser.newPage({viewport:{width:390,height:780}});
page.setDefaultTimeout(8000);
try {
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
} finally {
  await browser.close();
}
