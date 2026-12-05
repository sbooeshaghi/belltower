export const $ = id => document.getElementById(id);

export function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

export function button(text, onClick, className) {
  const node = element('button', text, className);
  node.type = 'button';
  node.addEventListener('click', onClick);
  return node;
}

// Native popovers dismiss on Escape and outside clicks. Anchor them to their row.
export function dropdown(panel) {
  let trigger;
  const visible = () => panel.matches(':popover-open');
  function close() { if (visible()) panel.hidePopover(); }
  function position() {
    if (!trigger?.isConnected) { close(); return; }
    const box = trigger.getBoundingClientRect(), gap = 4, margin = 8;
    const left = Math.max(margin, Math.min(box.right - panel.offsetWidth, innerWidth - panel.offsetWidth - margin));
    const below = box.bottom + gap;
    panel.style.left = left + 'px';
    panel.style.top = (below + panel.offsetHeight <= innerHeight - margin ? below :
      Math.max(margin, box.top - panel.offsetHeight - gap)) + 'px';
  }
  panel.addEventListener('toggle', () => {
    if (!visible()) { trigger?.setAttribute('aria-expanded', 'false'); return; }
    position();
  });
  panel.addEventListener('keydown', event => {
    if (!['ArrowDown','ArrowUp','Home','End'].includes(event.key) || event.target.tagName === 'INPUT') return;
    const items = [...panel.querySelectorAll('button:enabled')].filter(item => item.getClientRects().length);
    if (!items.length) return;
    const at = items.indexOf(document.activeElement);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 :
      (at + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
    event.preventDefault(); items[next].focus();
  });
  window.addEventListener('resize', () => { if (visible()) position(); });
  document.addEventListener('scroll', () => { if (visible()) position(); }, true);
  return {close, visible, open(anchor) {
    if (visible() && trigger === anchor) { close(); return false; }
    trigger?.setAttribute('aria-expanded','false'); trigger = anchor;
    if (!visible()) panel.showPopover({source:anchor});
    anchor.setAttribute('aria-expanded','true'); position();
    panel.querySelector('button:not([hidden]):enabled')?.focus({preventScroll:true});
    return true;
  }};
}
