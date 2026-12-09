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
  let last, remoteNav, opening = "";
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
      for (const id of ["workspace", "sidebar", "details"]) {
        const region = document.getElementById(id);
        if (region) region.inert = Boolean(key);
      }
    }
  };
  window.renderWorkspaceRail = (entries, active, home, styles) => {
    const rail = document.querySelector(home ? "#desktop-rail" : "#app > .rail");
    if (!rail) return;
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
      if (home) rail.prepend(nav);
      else {
        // A routed document cannot enumerate other hosts from the desktop rail.
        const slot = document.createElement("div");
        slot.className = "desktop-nav-slot";
        const shadow = slot.attachShadow({mode:"closed"});
        const style = document.createElement("style"); style.textContent = styles;
        shadow.append(style, nav); rail.prepend(slot);
        remoteNav = nav;
      }
      nav.onclick = event => {
        if (!home && !event.isTrusted) return;
        const button = event.target.closest("button");
        if (!button) return;
        const message = {action: button.dataset.key ? "switch" : "home", value: button.dataset.key || ""};
        window.webkit.messageHandlers[home ? "desktop" : "workspaceNavigation"].postMessage(message);
      };
      if (!home) {
        const toggle = document.getElementById("show-sidebar");
        toggle.classList.replace("brand-mark", "icon-control");
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        svg.setAttribute("class", "glyph"); svg.setAttribute("aria-hidden", "true");
        const use = document.createElementNS(svg.namespaceURI, "use");
        use.setAttribute("href", "#i-panel-right");
        svg.append(use); toggle.replaceChildren(svg);
      }
    }
    const signature = JSON.stringify([active, entries.map(e => [e.key, e.name, e.ownerName])]);
    if (signature === last) return;
    last = signature;
    const focused = nav.getRootNode().activeElement;
    const focus = nav.contains(focused) ? focused.dataset.key || "" : null;
    const item = (key, title, mark) => {
      const button = document.createElement("button");
      button.type = "button"; button.className = "desktop-shortcut"; button.dataset.key = key;
      button.title = title; button.setAttribute("aria-label", title);
      if (key === active) button.setAttribute("aria-current", "page");
      button.append(mark);
      return button;
    };
    const brand = badge("B"); brand.classList.add("desktop-brand");
    const shortcuts = entries.map(entry => item(entry.key, entry.name + " · " + entry.ownerName, window.workspaceBadge(entry)));
    nav.replaceChildren(item("", "Workspaces home", brand), ...shortcuts);
    pending(nav);
    if (focus !== null) [...nav.children].find(button => button.dataset.key === focus)?.focus({preventScroll: true});
  };
  // Notify the desktop when the routed UI can be shown or needs a human action.
  const bridge = window.webkit?.messageHandlers?.workspaceNavigation;
  const shell = document.getElementById("app"), loading = document.getElementById("loading");
  if (bridge && shell && (location.pathname === "/workspace" || /^\/connect\/[a-f0-9]{64}\/workspace$/.test(location.pathname))) {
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
