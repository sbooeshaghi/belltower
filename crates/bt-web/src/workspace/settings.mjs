import {$, element} from './dom.mjs';

function providerCommands(hosted) {
  const command = hosted ? './deploy/reference-host/bt-host provider' : 'belltower';
  const location = hosted ? 'The site administrator sets these keys on the host.' : 'Set these keys in the terminal on the computer running Belltower.';
  $('model-key-location').textContent = location;
  $('search-key-location').textContent = location;
  function rows(id, entries) {
    $(id).replaceChildren(...entries.map(([label, operation]) => {
      const row = element('div',null,'settings-row');
      row.append(element('strong',label), element('code',command+' '+operation));
      return row;
    }));
  }
  rows('model-key-commands',[['OpenRouter','login openrouter'],['OpenAI','login openai'],['Anthropic','login anthropic']]);
  rows('search-key-commands',[['OpenAI','web login openai'],['OpenAI alpha (when enabled)','web login openai_alpha'],['Exa','web login exa']]);
}

export function bindSettings({hosted, showWorkspace, hideWorkspace, loadApproval}) {
  providerCommands(hosted);
  const links = [...$('settings-page').querySelectorAll('.settings-nav a')];
  const locationPath = () => location.pathname+location.search;
  function route() {
    const match = /^#settings(?:\/(general|models|search))?$/.exec(location.hash);
    const open = Boolean(match);
    $('settings-page').hidden = !open;
    $('app').classList.toggle('in-settings',open);
    $('settings').setAttribute('aria-expanded',String(open));
    if (!open) { showWorkspace(); return; }
    hideWorkspace();
    const section = match[1] || 'general';
    for (const link of links) {
      const name = link.hash.split('/')[1];
      $('settings-'+name).hidden = name !== section;
      if (name === section) link.setAttribute('aria-current','page'); else link.removeAttribute('aria-current');
    }
    $('settings-'+section).querySelector('h2').focus({preventScroll:true});
    if (section === 'general') void loadApproval();
  }
  for (const link of links) link.onclick = event => {
    event.preventDefault();
    history.replaceState(history.state,'',locationPath()+link.hash);
    route();
  };
  $('settings').onclick = () => {
    if (!$('settings-page').hidden) { $('leave-settings').click(); return; }
    history.pushState({workspaceSettings:true},'',locationPath()+'#settings/general');
    route();
  };
  $('leave-settings').onclick = () => {
    if (history.state?.workspaceSettings) history.back();
    else { history.replaceState(null,'',locationPath()); route(); }
    $('settings').focus();
  };
  window.addEventListener('hashchange',route);
  return route;
}
