// Runs in the Mac app's isolated WebKit world. Other hosts' names stay in closed shadow roots.
(() => {
  const bridge = window.webkit?.messageHandlers?.workspaceNavigation;
  const send = body => bridge.postMessage(body);
  let directory, snapshotObserver;
  const sent = new Map();
  window.setWorkspaceOpening = key => {
    for (const el of document.querySelectorAll('#tray-controls,#workspace,#direct-view,#chat-draft,#details,#sidebar,#settings-page'))
      el.inert = Boolean(key);
  };
  window.renderConversationDirectory = (entries,active,hosts,signedOut) => {
    if (document.getElementById('app')?.hidden || !document.getElementById('chats')) return;
    directory ||= window.mountChatDirectory({isolated:true,
      openHost:value => send({action:'ownedHost',value}),
      open:(value,kind,id) => kind === 'workspace' ? send({action:'switch',value}) : send({action:'conversation',value,kind,id:id || ''}),
      remember:(value,items) => send({action:'recent',value,items}),
      manage:() => send({action:'directory'}), join:() => send({action:'joinPage'}), create:() => send({action:'newPage'}),
      signIn:() => send({action:'signin'}),
    });
    directory(entries,active,hosts,signedOut);
    const snapshots = document.getElementById('host-conversations');
    if (snapshots && !snapshotObserver) {
      const publish = () => {
        for (const row of snapshots.children) {
          const json = row.textContent, space = row.dataset.space;
          if (sent.get(space) === json) continue;
          const items = JSON.parse(json);
          sent.set(space,json); send({action:'catalog',space,items});
        }
      };
      snapshotObserver = new MutationObserver(publish);
      snapshotObserver.observe(snapshots,{subtree:true,childList:true}); publish();
    }
  };
  // Notify the desktop when the routed UI can be shown or needs a human action.
  const shell = document.getElementById("app"), loading = document.getElementById("loading");
  if (bridge && shell && (location.pathname === "/workspace" || /^\/connect\/[a-f0-9]{64}\/workspace$/.test(location.pathname))) {
    const workspaces = document.getElementById('settings-workspaces');
    if (location.pathname === '/workspace' && workspaces) {
      const checkAccount = () => { if (!workspaces.hidden && !document.getElementById('settings-page').hidden) send({action:'checkAccount'}); };
      const settingsObserver = new MutationObserver(checkAccount);
      settingsObserver.observe(workspaces,{attributes:true,attributeFilter:['hidden']});
      settingsObserver.observe(document.getElementById('settings-page'),{attributes:true,attributeFilter:['hidden']});
      checkAccount();
    }
    // These gestures open bundled forms. Only the bundled page can submit them.
    document.addEventListener('click', event => {
      const button = event.target.closest?.('#draft-join, #draft-new-workspace');
      if (!event.isTrusted || !button || !button.closest('#chat-draft')) return;
      event.preventDefault(); event.stopImmediatePropagation();
      bridge.postMessage({action:button.id === 'draft-join' ? 'joinPage' : 'newPage'});
    }, true);
    const observer = new MutationObserver(notify);
    let lastAction;
    function notify() {
      const action = !shell.hidden ? "ready" : loading?.querySelector("button") ? "attention" : "";
      if (action === "ready") observer.disconnect();
      if (action && action !== lastAction) bridge.postMessage({action});
      lastAction = action;
    }
    observer.observe(shell, {attributes:true, attributeFilter:["hidden"]});
    if (loading) observer.observe(loading, {childList:true, subtree:true});
    notify();
  }
})();
