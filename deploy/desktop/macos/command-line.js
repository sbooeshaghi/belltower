// Bundled with the Mac app, in an isolated WebKit world for both local and hosted chats.
(() => {
  const settings = document.getElementById('settings-page');
  const general = document.getElementById('settings-general');
  const bridge = window.webkit?.messageHandlers?.commandLine;
  if (!settings || !general || !bridge) return;

  const link = settings.querySelector('a[href="#settings/general"]');
  if (link) link.dataset.keywords += ' install command line command-line tools cli terminal belltower bt-record';
  const row = document.createElement('div');
  row.id = 'command-line-tools';
  row.className = 'settings-row';
  row.style.flexWrap = 'wrap';
  row.innerHTML = `<div>Command-line tools
    <div><small role="status">Run belltower and bt-record in Terminal on this Mac.</small></div>
    <details hidden><summary>Terminal setup</summary>
      <p>Run <code>~/.local/bin/belltower</code> in Terminal.</p>
      <p>If Terminal can’t find <code>belltower</code>, add this line to <code>~/.zshrc</code> and open a new terminal.</p>
      <code>export PATH="$PATH:$HOME/.local/bin"</code>
    </details></div>
    <button class="control" type="button" aria-label="Install command-line tools" disabled>Install…</button>`;
  general.append(row);
  const button = row.querySelector('button');
  const info = row.querySelector('small');
  const help = row.querySelector('details');
  const intro = info.textContent;
  info.style.color = 'var(--muted)';
  let pending = false;

  async function update(action) {
    if (pending || settings.hidden || general.hidden) return;
    pending = true;
    button.disabled = true;
    try {
      const {state, message} = await bridge.postMessage(action);
      const installed = state === 'installed';
      help.hidden = !installed;
      button.hidden = installed || state === 'unavailable';
      info.textContent = installed ? 'Installed in ~/.local/bin. Updates with Belltower.' : message || intro;
      button.textContent = state === 'conflict' ? 'Check again' : 'Install…';
      button.setAttribute('aria-label', state === 'conflict' ? 'Check command-line tools again' : 'Install command-line tools');
      button.onclick = event => {
        if (event.isTrusted) void update(state === 'conflict' ? 'status' : 'install');
      };
    } catch {
      info.textContent = 'Reopen General to check your command-line tools.';
      button.hidden = true;
    } finally {
      button.disabled = false;
      pending = false;
    }
  }
  const observer = new MutationObserver(() => update('status'));
  for (const section of [settings, general]) observer.observe(section, {attributes:true, attributeFilter:['hidden']});
  update('status');
})();
