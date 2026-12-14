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

export function attachmentPreview(control, attachment) {
  control.hidden = !attachment;
  if (!attachment) {
    if (control.firstChild) control.replaceChildren();
    return;
  }
  const {image, name} = attachment;
  const label = 'Remove ' + name;
  if (control.firstElementChild?.dataset.hash === image.hash && control.title === label) return;
  const picture = element('img');
  picture.alt = ''; picture.dataset.hash = image.hash;
  picture.src = 'data:' + image.media_type + ';base64,' + image.data;
  control.title = label;
  control.setAttribute('aria-label',label);
  control.replaceChildren(picture,element('span',name),element('span','×'));
}

// Keep contextual choices beside the composer, including when its controls wrap.
export function showPicker(dialog, anchor, anchored = () => true, align = 'start') {
  if (!anchor) { dialog.showModal(); return; }
  const place = () => {
    const atAnchor = anchored();
    dialog.classList.toggle('context-picker', atAnchor);
    if (!atAnchor) {
      for (const prop of ['left','top','max-height']) dialog.style.removeProperty(prop);
      return;
    }
    const box = anchor.getBoundingClientRect(), gap = 6, margin = 8;
    const above = box.top - gap - margin, below = innerHeight - box.bottom - gap - margin;
    dialog.style.maxHeight = Math.max(80, Math.max(above, below)) + 'px';
    const left = align === 'end' ? box.right - dialog.offsetWidth : box.left;
    dialog.style.left = Math.max(margin, Math.min(left, innerWidth - dialog.offsetWidth - margin)) + 'px';
    dialog.style.top = (above >= dialog.offsetHeight || above > below ? Math.max(margin, box.top-gap-dialog.offsetHeight) : box.bottom+gap) + 'px';
  };
  dialog.classList.add('context-picker');
  dialog.showModal();
  anchor.setAttribute('aria-expanded','true');
  place();
  const observer = new ResizeObserver(place);
  observer.observe(dialog); observer.observe(anchor);
  window.addEventListener('resize',place);
  dialog.addEventListener('close', () => {
    observer.disconnect(); window.removeEventListener('resize',place);
    dialog.classList.remove('context-picker');
    for (const key of ['left','top','max-height']) dialog.style.removeProperty(key);
    anchor.setAttribute('aria-expanded','false');
    if (anchor.isConnected && anchor.getClientRects().length) anchor.focus({preventScroll:true});
  },{once:true});
}

// Native popovers dismiss on Escape and outside clicks. Anchor them to their row.
export function dropdown(panel,{align = 'end', positionAt} = {}) {
  let trigger;
  const visible = () => panel.matches(':popover-open');
  function close() { if (visible()) panel.hidePopover(); }
  function position() {
    if (!trigger?.getClientRects().length) { close(); return; }
    const box = (positionAt || trigger).getBoundingClientRect(), gap = 4, margin = 8;
    const start = align === 'start' ? box.left : box.right - panel.offsetWidth;
    const left = Math.max(margin, Math.min(start, innerWidth - panel.offsetWidth - margin));
    const below = box.bottom + gap;
    panel.style.left = left + 'px';
    panel.style.top = (below + panel.offsetHeight <= innerHeight - margin ? below :
      Math.max(margin, box.top - panel.offsetHeight - gap)) + 'px';
  }
  const observer = new ResizeObserver(() => { if (visible()) position(); });
  observer.observe(panel);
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
