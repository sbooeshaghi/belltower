const links = [...document.querySelectorAll('.platforms a')];
const platform = navigator.platform;
const cli = /^Mac/.test(platform) ? '#mac-cli' : /^Win/.test(platform) ? '#windows' : '#linux';
const suggested = /Android|iPhone|iPad/.test(navigator.userAgent) || /^Mac/.test(platform) ? '#mac' : cli;

function selectPlatform() {
  const hash = location.hash;
  const selected = hash === '#cli' ? cli : links.find(link => link.hash === hash)?.hash || suggested;
  for (const link of links) {
    const active = link.hash === selected;
    document.getElementById(link.hash.slice(1)).hidden = !active;
    if (active) link.setAttribute('aria-current','true');
    else link.removeAttribute('aria-current');
  }
  if (hash === '#agent') {
    const agent = document.getElementById('agent');
    agent.open = true;
    agent.scrollIntoView();
  } else {
    window.scrollTo(0,0);
  }
}
window.addEventListener('hashchange',selectPlatform);
selectPlatform();

for (const button of document.querySelectorAll('[data-copy]')) {
  const status = document.createElement('span');
  status.className = 'copy-status';
  status.setAttribute('role','status');
  button.after(status);
  button.hidden = false;
  button.addEventListener('click', async () => {
    const content = document.getElementById(button.dataset.copy);
    try {
      await navigator.clipboard.writeText(content.textContent.trim());
      status.textContent = 'Copied';
    } catch {
      const selection = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(content);
      selection.removeAllRanges();
      selection.addRange(range);
      status.textContent = 'Selected. Use Copy on your device.';
    }
  });
}
