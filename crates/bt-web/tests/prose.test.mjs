import assert from 'node:assert/strict';
import test from 'node:test';
import {renderProse, renderStreamingProse} from '../src/workspace/prose.mjs';

// Exercise the renderer without a browser dependency. Only tree operations
// used by these examples are needed; a fragment contributes its children.
class Node {
  constructor(tagName, text = '') {
    this.tagName = tagName;
    this.textContent = text;
    this.childNodes = [];
  }
  get lastChild() { return this.childNodes.at(-1); }
  replaceChildren() { this.childNodes = []; }
  append(...nodes) {
    for (const node of nodes) {
      if (node.tagName === '#fragment') this.append(...node.childNodes);
      else { this.childNodes.push(node); node.parent = this; }
    }
  }
  remove() { this.parent.childNodes.splice(this.parent.childNodes.indexOf(this), 1); }
  tree() { return [this.tagName, this.textContent, ...this.childNodes.map(n => n.tree())]; }
}

test('every growing Markdown prefix matches the saved renderer and keeps finished blocks mounted', t => {
  const original = globalThis.document;
  globalThis.document = {
    createElement:tag => new Node(tag),
    createTextNode:text => new Node('#text', text),
    createDocumentFragment:() => new Node('#fragment')
  };
  t.after(() => { if (original) globalThis.document = original; else delete globalThis.document; });
  const live = new Node('div'), saved = new Node('div');
  const paragraph = '**First** 🧮\r\n\r\n';
  renderStreamingProse(live, paragraph);
  const first = live.childNodes[0];
  let source = paragraph;
  const tail = ['Next paragraph', '', '~~~lean', 'theorem demo', '', '-- still code', '~~~', '',
    '| A | B |', '|---|---|', '| 1 | 2 |', '', '- one', '- two', '', '<img src=x>'].join('\n');
  for (const char of tail) {
    source += char;
    renderStreamingProse(live, source);
    renderProse(saved, source);
    assert.deepEqual(live.tree(), saved.tree());
    assert.equal(live.childNodes[0], first);
  }
});
