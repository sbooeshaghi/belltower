import test from 'node:test';
import assert from 'node:assert/strict';
import {delimited} from '../src/workspace/files.mjs';

test('CSV keeps quoted separators, escaped quotes, embedded lines and empty fields', () => {
  assert.deepEqual(delimited('a,b,c\r\n1,"x\r\ny","a,""b"""\r\n2,,\r\n',','),
    {rows:[['a','b','c'],['1','x\r\ny','a,"b"'],['2','','']],clipped:false});
  assert.deepEqual(delimited('x\ty\n2\t3','\t').rows,[['x','y'],['2','3']]);
});
test('the preview bounds rows and columns and omits incomplete trailing records', () => {
  assert.equal(delimited('a\n'.repeat(205),',').rows.length,201);
  assert.equal(delimited('a\n'.repeat(205),',').clipped,true);
  assert.equal(delimited('a,'.repeat(90),',').rows[0].length,80);
  assert.deepEqual(delimited('name,data\n1,"incomp',',',false),{rows:[['name','data']],clipped:true});
});
