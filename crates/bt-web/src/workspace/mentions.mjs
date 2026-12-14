// The message stays plain text. Hosted mentions use the same stable participant ID as authors.
const handle = name => name.trim().replace(/\s+/gu, '_');
const word = /^[\p{L}\p{N}_-]+(?:\.[\p{L}\p{N}_-]+)*$/u;
const tokenFor = id => word.test(id) && id.toLowerCase() !== 'agent' ? '@'+id : '@['+id+']';

export function mentionOptions(members) {
  const counts = new Map();
  const subjects = new Set(members.map(member => member.subject.toLowerCase()));
  for (const {name} of members) {
    const key = handle(name).toLowerCase();
    counts.set(key, (counts.get(key) || 0)+1);
  }
  return members.map(({name, subject}) => {
    const alias = handle(name), key = alias.toLowerCase();
    const unique = counts.get(key) === 1 && key !== 'agent' && word.test(alias)
      && (!subjects.has(key) || key === subject.toLowerCase());
    return {name, subject, alias:unique ? '@'+alias : tokenFor(subject), token:tokenFor(subject)};
  });
}

export function mentionParts(text, choices) {
  const parts = [];
  let end = 0;
  for (const match of text.matchAll(/(`+)[\s\S]*?(?:\1|$)|(?<!\S)@(?:\[[^\]\n]+\]|[\p{L}\p{N}_-]+(?:\.[\p{L}\p{N}_-]+)*)(?=$|[\s.,:;!?()])/gu)) {
    if (match[1]) continue;
    const target = choices.find(item => item.token === match[0])
      || choices.find(item => item.alias === match[0]);
    if (!target) continue;
    parts.push({text:text.slice(end,match.index)}, {text:match[0],target});
    end = match.index+match[0].length;
  }
  parts.push({text:text.slice(end)});
  return parts;
}

// A leading person mention addresses a colleague; mentions in a question are references.
export function addressesPerson(parts) {
  return !!parts.find(part => part.target || part.text.trim())?.target;
}

export function bindMentions(input, trigger, list, choices, onInput, includeAgent = true) {
  let items = [], active = 0, start = 0;
  const close = () => {
    list.hidden = true;
    input.setAttribute('aria-expanded','false');
    input.removeAttribute('aria-activedescendant');
  };
  function choose(index) {
    input.setRangeText(items[index].alias+' ',start,input.selectionEnd,'end');
    close(); input.focus(); onInput();
  }
  function point(index) {
    active = index;
    Array.from(list.children).forEach((node,i) => node.setAttribute('aria-selected', String(i === index)));
    input.setAttribute('aria-activedescendant',list.children[index].id);
    list.children[index].scrollIntoView({block:'nearest'});
  }
  function open() {
    const prefix = input.value.slice(0,input.selectionStart);
    const match = /(?:^|\s)@([\p{L}\p{N}_.-]*)$/u.exec(prefix);
    if (!match || input.selectionEnd !== input.selectionStart || prefix.replace(/(`+)[\s\S]*?\1/g,'').includes('`')) return close();
    const query = match[1].toLowerCase();
    start = prefix.lastIndexOf('@');
    const people = choices();
    const options = (typeof includeAgent === 'function' ? includeAgent() : includeAgent) ? [{name:'Agent',alias:'@agent',subject:''}, ...people] : people;
    items = options.filter(item =>
      [item.name,item.alias,item.subject].some(value => value.toLowerCase().includes(query)));
    if (!items.length) return close();
    list.replaceChildren(...items.map((item,index) => {
      const node = document.createElement('button');
      node.type = 'button'; node.tabIndex = -1;
      node.id = list.id+'-option-'+index;
      node.setAttribute('role','option');
      node.textContent = item.name;
      if (item.subject && items.some(other => other !== item && other.name.toLowerCase() === item.name.toLowerCase())) {
        node.append(' · '+item.subject);
      }
      node.onmousedown = event => event.preventDefault();
      node.onclick = () => choose(index);
      return node;
    }));
    list.hidden = false;
    input.setAttribute('aria-expanded','true');
    point(0);
  }
  trigger.onclick = () => {
    const caret = input.selectionStart;
    input.setRangeText((caret && !/\s/.test(input.value[caret-1]) ? ' ' : '')+'@',caret,input.selectionEnd,'end');
    input.focus(); onInput(); open();
  };
  input.addEventListener('input', open);
  input.addEventListener('click',open);
  input.addEventListener('blur',close);
  input.addEventListener('keydown',event => {
    if (list.hidden || event.isComposing) return;
    if (['ArrowDown','ArrowUp','Tab','Enter','Escape'].includes(event.key) && !event.shiftKey) {
      event.preventDefault(); event.stopImmediatePropagation();
      if (event.key === 'Escape') close();
      else if (event.key === 'Enter' || event.key === 'Tab') choose(active);
      else point((active + (event.key === 'ArrowDown' ? 1 : -1) + items.length)%items.length);
    } else if (['ArrowLeft','ArrowRight','Home','End'].includes(event.key)) close();
  }, true);
  return () => { if (!list.hidden) open(); };
}
