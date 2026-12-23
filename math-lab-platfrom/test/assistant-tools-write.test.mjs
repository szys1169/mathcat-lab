import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {AssistantStore} from '../src/assistant-store.mjs';
import {createWriteActions} from '../src/assistant-tools-write.mjs';

test('drafting performs no kernel writes and separate confirmation cards create and start exactly once', async t=>{
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-write-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const sessions = await new AssistantStore(root).load();
  let snapshot = {id:'p',problem_version:1,event_cursor:4,project_control:{revision:1},model_selection:{revision:0},runs:[]};
  const writes = [];
  const actions = createWriteActions({sessions,client:{request:async (path,options)=>{
    if (options.method==='POST') {
      writes.push({path,options});
      return path.endsWith('/runs')?{run:{id:'r'}}:{project:{id:'p'}};
    }
    return {project:snapshot};
  }}});
  const initial = await sessions.bind('w');
  const runTool = (name,input,scope)=>actions.tools(()=>{}).find(tool=>tool.name===name).run(input,scope);
  const {draft} = await runTool('draft_research_plan',{title:'Finite sums',problem:'Prove the identity.',plan:'Check n=1.'},initial);
  const {confirmation:create} = await runTool('create_project',{draft_id:draft.id},initial);
  assert.match(create.summary,/Check n=1/);
  assert.deepEqual(writes,[]);
  const resolve = (scope,card)=>sessions.resolveConfirmation(scope.id,scope.scopeId,card.id,'confirm',
    item=>actions.confirm(item,scope));
  const created = await resolve(initial,create);
  await resolve(initial,create);
  assert.equal(created.result.projectId,'p');
  assert.equal(writes.length,1);
  const scope = await sessions.bind('w','p');
  const {confirmation:start} = await runTool('start_run',{duration_seconds:600,mode:'delegated'},scope);
  assert.notEqual(start.id,create.id);
  assert.equal(writes.length,1);
  snapshot = {...snapshot,event_cursor:18};
  await resolve(scope,start);
  assert.equal(writes.length,2);
  assert.equal(writes[1].options.body.expected_versions.problem_version,1);
  assert.ok(writes[1].options.idempotencyKey);
  const {confirmation:stale} = await runTool('start_run',{duration_seconds:600,mode:'delegated'},scope);
  snapshot = {...snapshot,problem_version:2};
  assert.equal((await resolve(scope,stale)).state,'expired');
  assert.equal(writes.length,2);
});

test('confirming start_run rechecks for an active run before writing', async t=>{
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-run-active-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const sessions = await new AssistantStore(root).load();
  let snapshot = {id:'p',problem_version:1,project_control:{revision:1},model_selection:{revision:0},runs:[]};
  const writes = [];
  const actions = createWriteActions({sessions,client:{request:async (path,options)=>{
    if (options.method==='POST') { writes.push({path,options}); return {run:{id:'r2'}}; }
    return {project:snapshot};
  }}});
  const scope = await sessions.bind('w','p');
  const {confirmation} = await actions.tools(()=>{}).find(tool=>tool.name==='start_run')
    .run({duration_seconds:600,mode:'delegated'},scope);
  snapshot = {...snapshot,runs:[{id:'r1',state:'running'}]};
  const resolved = await sessions.resolveConfirmation(scope.id,scope.scopeId,confirmation.id,'confirm',
    item=>actions.confirm(item,scope));
  assert.equal(resolved.state,'expired');
  assert.equal(resolved.expiredReason,'run_active');
  assert.match(resolved.message,/已有运行/);
  assert.deepEqual(writes,[]);
});

test('one click sends the whole saved plan to a new project and starts only that project once',async t=>{
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-plan-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const sessions = await new AssistantStore(root).load();
  const scope = await sessions.bind('w','old');
  const events = [], writes = [], started = [];
  const actions = createWriteActions({sessions,client:{request:async (path,options)=>{
    if (options.method==='POST') {
      writes.push({path,...options});
      return path.endsWith('/runs')?{run:{id:'run'}}:{project:{id:'new'}};
    }
    return {project:{id:'new',problem_version:1,project_control:{revision:1},model_selection:{revision:0},runs:[]}};
  }},onProjectCreated:async()=>({id:'new-chat'}),onRunStarted:async (id,run,binding)=>started.push([id,run.id,binding.conversationId])});
  const tools = actions.tools((name,data)=>events.push({name,...data}));
  await tools.find(tool=>tool.name==='draft_research_plan').run({
    title:'有限和',problem:'求和 S',plan:'先列边界条件。\n单独检查 q=1。',
  },scope);
  const card = events.find(row=>row.name==='confirmation.requested')?.confirmation;
  assert.ok(card);
  assert.equal(writes.length,0);
  const launch = start=>sessions.resolveConfirmation(scope.id,scope.scopeId,card.id,'confirm',
    item=>actions.confirm(item,scope,start));
  await assert.rejects(launch({mode:'delegated',duration_seconds:-60}),{status:400});
  assert.equal(writes.length,0);
  const settings = {mode:'collaborative',duration_seconds:180};
  const [first,replay] = await Promise.all([launch(settings),launch(settings)]);
  assert.deepEqual(first.result,{projectId:'new',conversationId:'new-chat',runId:'run'});
  assert.deepEqual(first.result,replay.result);
  assert.deepEqual(writes.map(row=>row.path),['/api/v2/research/projects','/api/v2/research/projects/new/runs']);
  assert.equal(writes[0].body.problem,'求和 S\n\n研究方案\n先列边界条件。\n单独检查 q=1。');
  assert.equal(writes[1].body.start_authorized,true);
  assert.equal(writes[1].body.duration_seconds,180);
  assert.equal(writes[1].body.mode,'collaborative');
  assert.equal(writes[1].body.expected_versions.problem_version,1);
  assert.deepEqual(started,[['new','run','new-chat']]);
});
