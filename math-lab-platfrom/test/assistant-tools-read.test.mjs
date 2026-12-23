import test from 'node:test';
import assert from 'node:assert/strict';
import {createReadTools} from '../src/assistant-tools-read.mjs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

test('snapshot tool uses the server-bound project and gives the model a bounded public projection', async () => {
  const calls = [];
  const tools = createReadTools({client:{request:async (...args)=>{
    calls.push(args);
    return {project:{id:'p',problem:'界'.repeat(13000),revision:4,memory_catalog_revision:27,
      invocation_records:[{id:'i',status:'committed',payload:{prepared:'private input'}}],
      usage:[{id:'i',state:'succeeded',host_memory_input:'private supply'}]}};
  }}});
  const snapshot = tools.find(tool=>tool.name==='read_project_snapshot');
  await assert.rejects(()=>snapshot.run({project_id:'other'},{projectId:'p'}),{code:'ASSISTANT_SCOPE_DENIED'});
  const result = await snapshot.run({},{projectId:'p'});
  assert.equal(calls.length,1);
  assert.equal(calls[0][0],'/api/v2/research/projects/p/snapshot');
  assert.equal(result.project.id,'p');
  assert.equal(result.project.memory_catalog_revision,27);
  assert.equal(result.truncated,true);
  assert.doesNotMatch(JSON.stringify(result),/private input|private supply/);
});

test('workspace reads reject secrets and symlink escapes while reading ordinary text', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-files-'));
  t.after(()=>fs.rm(root,{force:true,recursive:true}));
  const workspace = {id:'w',path:path.join(root,'workspace')};
  await fs.mkdir(workspace.path);
  await fs.writeFile(path.join(workspace.path,'work.md'),'Finite sum proof.');
  await fs.writeFile(path.join(workspace.path,'.env.local'),'secret sentinel');
  await fs.writeFile(path.join(workspace.path,'api-token.txt'),'secret sentinel');
  await fs.mkdir(path.join(workspace.path,'runtime'));
  await fs.writeFile(path.join(workspace.path,'runtime','debug.md'),'runtime sentinel');
  await fs.writeFile(path.join(root,'outside.md'),'outside sentinel');
  await fs.symlink(path.join(root,'outside.md'),path.join(workspace.path,'link.md'));
  const tool = createReadTools({client:{}}).find(item=>item.name==='read_workspace_state');
  assert.equal((await tool.run({path:'work.md'},{workspace})).text,'Finite sum proof.');
  for (const invalid of ['../outside.md','.env.local','api-token.txt','runtime/debug.md','link.md']) {
    await assert.rejects(()=>tool.run({path:invalid},{workspace}),error=>error.status===403);
  }
  assert.deepEqual((await tool.run({},{workspace})).entries.map(entry=>entry.name),['work.md']);
});
