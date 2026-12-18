// In the isolated desktop world, follow the chat's own unread announcement.
// Neither the conversation name nor message text crosses the bridge.
(() => {
  const bridge = window.webkit?.messageHandlers?.messageNotification;
  const notice = document.getElementById('message-notice');
  const open = document.getElementById('notice-open');
  if (!bridge || !notice || !open) return;

  // A connected host can announce interim text before its next tool call.
  // In a solo chat, wait for a fresh message after the agent finishes. Never
  // treat the Stop button disappearing (cancel, disconnect) as a new reply.
  function stillWorking() {
    if (!document.querySelector('#stop-turn:not([hidden])')) return false;
    const unread = document.querySelectorAll('#chats .chat-item[data-unread], #contacts [data-unread]');
    return unread.length === 1 && unread[0].matches('[aria-current="page"]') &&
      unread[0].closest('.chat-row')?.dataset.humanCount === '1';
  }

  let current;
  // The chat replaces the button text even for a second reply in the same chat.
  // Don't replay an announcement already present when the page opens.
  new MutationObserver(() => {
    // The controller has already classified committed messages. Only
    // untyped hosted pages need the older solo-progress check.
    const source = notice.dataset.source;
    const announce = !notice.hidden && (source === 'agent' || source === 'human' || !stillWorking());
    if (!announce && !current) return;
    current = announce ? crypto.randomUUID() : '';
    bridge.postMessage(current && source === 'agent' ? 'agent:' + current : current);
  }).observe(open, {childList:true});

  window.openMessageNotification = id => {
    if (current && current === id && !notice.hidden) open.click();
  };
})();
