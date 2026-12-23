import test from 'node:test';
import assert from 'node:assert/strict';
import {createReadTools} from '../src/assistant-tools-read.mjs';

test('assistant uses only four Memory GETs and keeps exact versions across cursor refresh and Unicode slices', async () => {
  const requests=[];
  const tools = createReadTools({client:{request:async (path,options)=>{
    requests.push(path);
    assert.equal(options.method,undefined);
    const url = new URL(path,'http://localhost');
    if (url.searchParams.get('cursor')) throw Object.assign(new Error('stale'),{status:409,code:'MEMORY_CURSOR_STALE'});
    if (url.pathname.endsWith('/memory')) return {items:[],catalog_revision:4,next_cursor:null};
    if (url.pathname.endsWith('/read')) return {reference:{memory_id:'m',revision:2},
      text:'🙂',offset:1,length:1,total_length:3,next_offset:2,source_refs:[{id:'source'}]};
    if (url.pathname.endsWith('/versions')) return {versions:[{memory_id:'m',revision:2}]};
    return {reuses:[],pins:[]};
  }}});
  const run = (tool,input)=>tools.find(row=>row.name===tool).run(input,{projectId:'p'});
  const list = await run('list_project_memory',{cursor:'stale'});
  assert.equal(list.resetPagination,true);
  assert.equal(list.catalog_revision,4);
  assert.deepEqual(list.items,[]);
  const body = await run('read_memory_body',{memory_id:'m',revision:2,offset:1,length:1});
  assert.equal(body.text,'🙂');
  assert.deepEqual(body.reference,{memory_id:'m',revision:2});
  assert.equal(body.truncated,true);
  assert.equal(body.next_offset,2);
  await run('read_memory_versions',{memory_id:'m'});
  await run('read_memory_uses',{memory_id:'m'});
  await assert.rejects(()=>run('read_memory_body',{memory_id:'m',offset:1,length:1}),{code:'ASSISTANT_BAD_TOOL_INPUT'});
  await assert.rejects(()=>run('read_memory_uses',{memory_id:'../x'}),{code:'ASSISTANT_INVALID_ID'});
  assert.deepEqual(requests,[
    '/api/v2/research/projects/p/memory?cursor=stale',
    '/api/v2/research/projects/p/memory',
    '/api/v2/research/projects/p/memory/m/read?revision=2&offset=1&length=1',
    '/api/v2/research/projects/p/memory/m/versions',
    '/api/v2/research/projects/p/memory/m/uses',
  ]);
});

test('old kernels, timeouts and unavailable revisions do not fall back to a different source',async ()=>{
  for (const [failure,code] of [
    [{status:404},'ASSISTANT_MEMORY_UNAVAILABLE'],
    [{name:'TimeoutError'},'ASSISTANT_KERNEL_TIMEOUT'],
    [{status:404,code:'MEMORY_NOT_FOUND'},'MEMORY_NOT_FOUND'],
    [null,'ASSISTANT_MEMORY_MISMATCH'],
  ]) {
    const calls=[];
    const tools=createReadTools({client:{async request(path) {
      calls.push(path);
      if (failure) throw Object.assign(new Error('unavailable'),failure);
      return {reference:{memory_id:'m',revision:3},offset:0};
    }}});
    const read=tools.find(tool=>tool.name==='read_memory_body');
    await assert.rejects(()=>read.run({memory_id:'m',revision:2,offset:0,length:100},{projectId:'p'}),{code});
    assert.deepEqual(calls,['/api/v2/research/projects/p/memory/m/read?revision=2&offset=0&length=100']);
  }
});
