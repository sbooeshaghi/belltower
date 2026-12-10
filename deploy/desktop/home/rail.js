// Shared by the bundled home and the Mac's isolated navigation content world.
(() => {
  const badge = name => {
    const parts = name.trim().split(/\s+/u);
    const letters = [parts[0], ...(parts.length > 1 ? [parts.at(-1)] : [])];
    const node = document.createElement("span");
    node.className = "desktop-badge";
    node.setAttribute("aria-hidden", "true");
    node.textContent = letters.map(word => Array.from(word)[0]).join("").toLocaleUpperCase();
    return node;
  };
  const color = key => Array.from(key).reduce((value, c) => (value * 31 + c.charCodeAt(0)) >>> 0, 0) % 4;
  window.workspaceBadge = entry => {
    const node = badge(entry.name);
    node.dataset.color = color(entry.key);
    return node;
  };
  let last, remoteNav, compactPicker, chatDirectory, filterKey = "", opening = "";
  function pending(nav) {
    if (!nav) return;
    for (const button of nav.children) {
      if (opening && button.dataset.key === opening) button.setAttribute("aria-busy", "true");
      else button.removeAttribute("aria-busy");
    }
  }
  window.setWorkspaceOpening = key => {
    opening = key;
    pending(remoteNav || document.querySelector("#desktop-rail .desktop-nav"));
    if (remoteNav) {
      const sidebar = compactPicker ? "#sidebar > :not(.sidebar-header), #sidebar .sidebar-header > :not(.desktop-nav-slot)" : "#sidebar";
      for (const region of document.querySelectorAll("#tray-controls, #workspace, #direct-view, #chat-draft, #details, " + sidebar)) {
        region.inert = Boolean(key);
      }
    }
  };
  window.renderWorkspaceRail = (entries, active, home, styles, hosts = []) => {
    const rail = document.querySelector(home ? "#desktop-rail" : "#app > .rail");
    if (!rail) return;
    const connections = document.getElementById('connections-directory');
    if (!home && connections && !connections.dataset.desktopBound) {
      connections.dataset.desktopBound = '1';
      connections.addEventListener('click', event => {
        if (!event.isTrusted) return;
        event.preventDefault();
        window.webkit.messageHandlers.workspaceNavigation.postMessage({action:'directory'});
      });
    }
    if (!home && !document.getElementById('app')?.hidden && document.getElementById('draft-destination') && window.mountChatDirectory) {
      const send = body => window.webkit.messageHandlers.workspaceNavigation.postMessage(body);
      chatDirectory ||= window.mountChatDirectory({isolated:true,
        openHost:value => send({action:'ownedHost',value}),
        open:(value,kind,id) => kind === 'workspace' ? send({action:'switch',value}) :
          send({action:'conversation',value,kind,id:id || ''}),
        remember:(value,items) => send({action:'recent',value,items}),
        manage:() => send({action:'directory'}), join:() => send({action:'joinPage'}), create:() => send({action:'newPage'}),
      });
      chatDirectory(entries,active,hosts);
    }
    let nav = home ? rail.querySelector(".desktop-nav") : remoteNav;
    if (!nav) {
      if (styles) {
        const style = document.createElement("style");
        style.textContent = styles;
        document.head.append(style);
        document.documentElement.classList.add("desktop-workspace");
      }
      nav = document.createElement("nav");
      nav.className = "desktop-nav";
      nav.setAttribute("aria-label", "Workspaces");
      const navigate = key => {
        if (!home && chatDirectory?.filter && document.getElementById('notification-list')) {
          filterKey = key || "";
          chatDirectory.filter(filterKey);
          for (const item of nav.children) {
            if (item.dataset.key === filterKey) item.setAttribute("aria-current","true");
            else item.removeAttribute("aria-current");
          }
          if (compactPicker) compactPicker.value = filterKey;
          if (document.getElementById("notification-list")?.hidden === false) document.getElementById("back-chats").click();
          return;
        }
        const message = {action: key ? "switch" : "home", value: key || ""};
        window.webkit.messageHandlers[home ? "desktop" : "workspaceNavigation"].postMessage(message);
      };
      if (home) rail.prepend(nav);
      else {
        // A routed document cannot enumerate other hosts from the desktop rail.
        const slot = document.createElement("div");
        slot.className = "desktop-nav-slot";
        const shadow = slot.attachShadow({mode:"closed"});
        const style = document.createElement("style"); style.textContent = styles;
        shadow.append(style, nav);
        const heading = document.querySelector("#app:has(> .tray-controls) > #sidebar .sidebar-header");
        if (heading) {
          slot.classList.add("foldable");
          compactPicker = document.createElement("select");
          compactPicker.className = "desktop-workspace-picker";
          compactPicker.setAttribute("aria-label", chatDirectory?.filter ? "Filter chats by workspace" : "Switch workspace");
          compactPicker.onchange = event => {
            if (!event.isTrusted) return;
            const key = compactPicker.value;
            compactPicker.value = compactPicker.dataset.active;
            navigate(key);
          };
          shadow.append(compactPicker);
          const compact = matchMedia("(max-width: 960px)");
          const place = () => {
            const focused = document.activeElement === slot;
            (compact.matches ? heading : rail).prepend(slot);
            if (focused) {
              const target = compact.matches ? compactPicker : nav.querySelector("[aria-current]") || nav.firstElementChild;
              target?.focus({preventScroll:true});
            }
          };
          compact.addEventListener("change",place);
          place();
        } else rail.prepend(slot);
        remoteNav = nav;
      }
      nav.onclick = event => {
        if (!home && !event.isTrusted) return;
        const button = event.target.closest("button");
        if (!button) return;
        navigate(button.dataset.key);
      };
      if (!home && !compactPicker) {
        const toggle = document.getElementById("show-sidebar");
        toggle.classList.replace("brand-mark", "icon-control");
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        svg.setAttribute("class", "glyph"); svg.setAttribute("aria-hidden", "true");
        const use = document.createElementNS(svg.namespaceURI, "use");
        use.setAttribute("href", "#i-panel-right");
        svg.append(use); toggle.replaceChildren(svg);
      }
    }
    if (!entries.some(e => e.key === filterKey)) filterKey = "";
    const filtering = !home && chatDirectory?.filter && document.getElementById("notification-list");
    const selected = filtering ? filterKey : active;
    const signature = JSON.stringify([active, entries.map(e => [e.key, e.name, e.ownerName])]);
    if (signature === last) return;
    last = signature;
    const focused = nav.getRootNode().activeElement;
    const focus = nav.contains(focused) ? focused.dataset.key || "" : null;
    const item = (key, title, mark) => {
      const button = document.createElement("button");
      button.type = "button"; button.className = "desktop-shortcut"; button.dataset.key = key;
      button.title = title; button.setAttribute("aria-label", title);
      if (key === selected) button.setAttribute("aria-current", "page");
      button.append(mark);
      return button;
    };
    const brand = badge("B"); brand.classList.add("desktop-brand");
    const shortcuts = entries.map(entry => item(entry.key, entry.name + " · " + entry.ownerName, window.workspaceBadge(entry)));
    nav.replaceChildren(item("", filtering ? "All chats" : "Belltower home", brand), ...shortcuts);
    if (compactPicker) {
      compactPicker.replaceChildren(new Option(filtering ? "All chats" : "Belltower home", ""),
        ...entries.map(entry => new Option(entry.name + " · " + entry.ownerName, entry.key)));
      compactPicker.dataset.active = selected || "";
      compactPicker.value = compactPicker.dataset.active;
    }
    pending(nav);
    if (focus !== null) [...nav.children].find(button => button.dataset.key === focus)?.focus({preventScroll: true});
  };
  // Notify the desktop when the routed UI can be shown or needs a human action.
  const bridge = window.webkit?.messageHandlers?.workspaceNavigation;
  const shell = document.getElementById("app"), loading = document.getElementById("loading");
  if (bridge && shell && (location.pathname === "/workspace" || /^\/connect\/[a-f0-9]{64}\/workspace$/.test(location.pathname))) {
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
