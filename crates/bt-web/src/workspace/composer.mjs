import {button, dropdown, element} from './dom.mjs';

// Both entry points invoke the same controls as a pointer click. Never send a
// command to the server, change host permissions, or interpret message prose.
export function composerCommands(input, plus, commands) {
  const menu = element('div',null,'dropdown compose-menu');
  menu.popover = 'auto';
  menu.id = input.id+'-actions';
  menu.setAttribute('aria-label','Add to chat');
  plus.setAttribute('aria-controls',menu.id);
  plus.setAttribute('aria-expanded','false');
  const actions = dropdown(menu,{align:'start'});
  document.body.append(menu);
  const enabled = ({control}) => control && !control.disabled && (!control.hidden || (control.type === 'file' && !plus.hidden));
  const available = () => commands.filter(enabled);
  function run(command) {
    actions.close();
    input.focus({preventScroll:true});
    command.control.click();
  }
  plus.onclick = () => {
    menu.replaceChildren(...available().filter(item => item.add).map(item =>
      button(item.label,() => run(item),'sidebar-item')));
    actions.open(plus);
  };

  const list = element('div',null,'commands');
  list.id = input.id+'-commands';
  list.hidden = true;
  list.setAttribute('role','listbox');
  list.setAttribute('aria-label','Chat commands');
  input.before(list);
  const mentions = input.getAttribute('aria-controls');
  let active = 0;
  function close() {
    if (list.hidden) return;
    list.hidden = true;
    input.setAttribute('aria-controls',mentions);
    input.setAttribute('aria-expanded','false');
    input.removeAttribute('aria-activedescendant');
  }
  function highlight(index) {
    const items = list.children;
    active = (index + items.length) % items.length;
    for (const row of items) row.setAttribute('aria-selected', String(row === items[active]));
    input.setAttribute('aria-activedescendant',items[active].id);
    items[active].scrollIntoView({block:'nearest'});
  }
  function update() {
    if (input.readOnly || !/^\/[a-z-]*$/i.test(input.value)) return close();
    const query = input.value.slice(1).toLowerCase();
    const matches = available().filter(item => item.name.startsWith(query));
    if (!matches.length) return close();
    list.replaceChildren(...matches.map(item => {
      const row = button('/'+item.name,() => {
        if (!enabled(item)) return close();
        close();
        input.value = '';
        input.dispatchEvent(new Event('input',{bubbles:true}));
        run(item);
      });
      row.id = list.id+'-'+item.name;
      row.tabIndex = -1;
      row.setAttribute('role','option');
      row.append(element('span',item.label));
      row.onmousedown = event => event.preventDefault();
      return row;
    }));
    list.hidden = false;
    input.setAttribute('aria-controls',list.id);
    input.setAttribute('aria-expanded','true');
    highlight(0);
  }
  input.addEventListener('input',update);
  input.addEventListener('blur',close);
  input.addEventListener('keydown',event => {
    if (list.hidden || event.isComposing || event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === 'Escape') close();
    else if (event.key === 'ArrowDown') highlight(active+1);
    else if (event.key === 'ArrowUp') highlight(active-1);
    else if (event.key === 'Enter' || event.key === 'Tab') list.children[active].click();
    else return;
    event.preventDefault();
    event.stopImmediatePropagation();
  },true);
}
