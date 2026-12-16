import {element} from './dom.mjs';

// Keep a PTY when another tray tab is selected. Closing its tab or leaving the
// task ends it. A recording never creates a terminal.
export function workspaceTerminals(live, currentRoot, participant) {
  const opened = new Map();
  let active;
  function close(page) {
    const shell = opened.get(page);
    if (!shell) return;
    opened.delete(page);
    if (shell.id) void live.json(shell.path+'/'+shell.id,{...shell.owner,action:'close'}).catch(() => {});
    shell.stop.abort(); shell.size?.disconnect(); shell.term?.dispose();
    if (active === shell) active = null;
  }
  function reset() { for (const page of opened.keys()) close(page); }
  window.addEventListener('pagehide',reset);
  async function attach(shell) {
    const [{Terminal},{FitAddon}] = await Promise.all([import('./xterm.mjs'),import('./xterm-fit.mjs')]);
    if (shell.stop.signal.aborted) return;
    const term = shell.term = new Terminal({fontSize:13,scrollback:1500,cursorBlink:true,
      fontFamily:'ui-monospace, SFMono-Regular, Menlo, monospace', theme:{background:'#20211f',foreground:'#f3f1ec'},
      linkHandler:{activate() {}}});
    term.parser.registerOscHandler(52,() => true);
    const fit = new FitAddon();
    term.loadAddon(fit); term.open(shell.screen);
    function fitScreen() {
      if (active === shell && shell.screen.clientWidth > 0 && shell.screen.clientHeight > 0) fit.fit();
    }
    fitScreen();
    shell.size = new ResizeObserver(fitScreen); shell.size.observe(shell.screen);
    if (active === shell) term.focus();
    const {signal} = shell.stop;
    let sizes = {cols:term.cols,rows:term.rows};
    const stream = await live.terminal(shell.path,{...shell.owner,...sizes},signal);
    let chain = Promise.resolve();
    function send(action) {
      chain = chain.then(() => {
        if (!signal.aborted) return live.json(shell.path+'/'+shell.id,{...shell.owner,...action},signal);
      }).catch(error => { if (!signal.aborted) { shell.status.textContent = error.message; shell.stop.abort(); } });
    }
    let text = '', timer;
    function flush() {
      clearTimeout(timer);
      // Splitting by Unicode scalar keeps pasted text valid at request boundaries.
      const chars = [...text]; text = '';
      for (let i=0; i<chars.length; i+=2048) send({action:'input',text:chars.slice(i,i+2048).join('')});
    }
    const reader = stream.pipeThrough(new TextDecoderStream()).getReader();
    let rest = '', ended = false;
    try {
      for (;;) {
        const packet = await reader.read();
        if (packet.done) break;
        rest += packet.value;
        let end;
        while ((end = rest.indexOf('\n')) >= 0) {
          const line = rest.slice(0,end); rest = rest.slice(end+1);
          if (!line) continue;
          const frame = JSON.parse(line);
          if (frame.id && !shell.id) {
            shell.id = frame.id;
            shell.status.textContent = frame.offline
              ? 'This terminal has no internet access. Output is recorded in this chat.'
              : frame.proxy ? 'Public internet via proxy. Terminal output is recorded in this chat.'
                            : 'Terminal output is recorded in this chat.';
            term.onData(value => { text += value; clearTimeout(timer); timer=setTimeout(flush,12); });
            term.onResize(size => { sizes=size; send({action:'resize',...size}); });
            if (term.cols !== sizes.cols || term.rows !== sizes.rows) send({action:'resize',cols:term.cols,rows:term.rows});
          } else if (frame.output) {
            const data = Uint8Array.from(atob(frame.output), c => c.charCodeAt(0));
            await new Promise(resolve => term.write(data,resolve));
          } else if (frame.closed) {
            ended = true; shell.status.textContent = frame.closed;
          }
        }
      }
      if (!ended && !signal.aborted) shell.status.textContent = 'Terminal disconnected.';
    } finally {
      clearTimeout(timer); reader.releaseLock(); shell.id = null;
      term.options.disableStdin = true; shell.size.disconnect();
    }
  }
  return {
    close, reset, hide() { active = null; },
    show(page, panel) {
      let shell = opened.get(page);
      if (!shell) {
        const root = currentRoot(), node = element('div',null,'workspace-terminal');
        const screen = element('div',null,'terminal-screen'), status = element('small','Opening terminal…','terminal-status');
        screen.setAttribute('aria-label','Project terminal'); status.setAttribute('role','status');
        node.append(screen,status);
        shell = {node,screen,status,path:'/sessions/'+root.session.session_id+'/terminal',
          owner:{branch_id:root.branch,participant:participant()},stop:new AbortController()};
        opened.set(page,shell); active = shell; panel.append(node);
        void attach(shell).catch(error => { if (!shell.stop.signal.aborted) shell.status.textContent = error.message; });
      } else {
        active = shell; panel.append(shell.node); shell.term?.focus();
      }
    }
  };
}
