import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {AssistantStore} from '../src/assistant-store.mjs';

test('one persisted workspace session isolates turns and fences writes after a project switch', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'assistant-session-'));
  t.after(() => fs.rm(root, {recursive:true, force:true}));
  const sessions = await new AssistantStore(root).load();
  const [first, concurrent] = await Promise.all([sessions.bind('w','p'),sessions.bind('w','p')]);
  assert.equal(first.id, concurrent.id);
  await sessions.addTurn(first.id, first.scopeId, {role:'user',content:'Question about p'});
  const alternate = await sessions.bind('w','q');
  assert.equal(alternate.id, first.id);
  assert.deepEqual(alternate.turns, []);
  await assert.rejects(
    () => sessions.addTurn(first.id, first.scopeId, {role:'assistant',content:'Late answer'}),
    {code:'ASSISTANT_SCOPE_CHANGED'},
  );
  const restarted = await new AssistantStore(root).load();
  const original = await restarted.bind('w','p');
  assert.equal(original.id, first.id);
  assert.deepEqual(original.turns.map(turn => turn.content), ['Question about p']);
});

test('pending confirmations settle once, expire by time and lose authority on restart', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'assistant-confirm-'));
  t.after(() => fs.rm(root, {recursive:true, force:true}));
  let time = 0;
  const sessions = await new AssistantStore(root,{now:()=>time}).load();
  const scope = await sessions.bind('w','p');
  const card = await sessions.requestConfirmation(scope.id,scope.scopeId,{kind:'start_run'});
  let writes = 0;
  const perform = async () => ({runId:'run-'+ ++writes});
  const completed = await Promise.all([
    sessions.resolveConfirmation(scope.id,scope.scopeId,card.id,'confirm',perform),
    sessions.resolveConfirmation(scope.id,scope.scopeId,card.id,'confirm',perform),
  ]);
  assert.equal(writes,1);
  assert.deepEqual(completed.map(item=>item.state),['confirmed','confirmed']);
  const cancelled = await sessions.requestConfirmation(scope.id,scope.scopeId,{kind:'start_run'});
  assert.equal((await sessions.resolveConfirmation(scope.id,scope.scopeId,cancelled.id,'cancel',perform)).state,'cancelled');
  const expired = await sessions.requestConfirmation(scope.id,scope.scopeId,{kind:'start_run'});
  time = 30 * 60 * 1000;
  assert.equal((await sessions.resolveConfirmation(scope.id,scope.scopeId,expired.id,'confirm',perform)).state,'expired');
  assert.equal(writes,1);
  const interrupted = await sessions.requestConfirmation(scope.id,scope.scopeId,{kind:'start_run'});
  const restarted = await new AssistantStore(root,{now:()=>time}).load();
  const recovered = await restarted.bind('w','p');
  assert.equal(recovered.pendingConfirmations.find(item=>item.id===interrupted.id).state,'expired');
});

test('the workspace turn budget survives a project switch and is independent across workspaces',async t=>{
  const root=await fs.mkdtemp(path.join(os.tmpdir(),'assistant-limit-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const store=await new AssistantStore(root).load();
  const send=scope=>store.addTurn(scope.id,scope.scopeId,{role:'user',content:'Read.'},{maxTurns:1});
  await send(await store.bind('w','a'));
  const other=await store.bind('w','b');
  await assert.rejects(()=>send(other),{code:'ASSISTANT_SESSION_LIMIT'});
  assert.equal((await send(await store.bind('w2','c'))).projectId,'c');
});

test('an expired confirmation cannot be rebuilt from the same draft after a restart or a project switch', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'assistant-expire-'));
  t.after(() => fs.rm(root, {recursive:true, force:true}));
  const sessions = await new AssistantStore(root).load();
  const scope = await sessions.bind('w','p');
  const draft = await sessions.saveDraft(scope.id,scope.scopeId,{title:'Finite sums',problem:'Prove it.',plan:'Check n=1.'});
  const card = await sessions.requestConfirmation(scope.id,scope.scopeId,{kind:'create_project',draftId:draft.id});
  const restarted = await new AssistantStore(root).load();
  const recovered = await restarted.bind('w','p');
  const expired = recovered.pendingConfirmations.find(row => row.id===card.id);
  assert.equal(expired.state,'expired');
  assert.equal(expired.expiredReason,'session_reloaded');
  assert.ok(expired.resolvedAt);
  await assert.rejects(
    () => restarted.requestConfirmation(recovered.id,recovered.scopeId,{kind:'create_project',draftId:draft.id}),
    {code:'ASSISTANT_DRAFT_EXPIRED'},
  );
  const draft2 = await restarted.saveDraft(recovered.id,recovered.scopeId,{title:'Again',problem:'Prove it.',plan:'Check n=2.'});
  const pending = await restarted.requestConfirmation(recovered.id,recovered.scopeId,{kind:'create_project',draftId:draft2.id});
  await restarted.bind('w','q');
  const back = await restarted.bind('w','p');
  const switched = back.pendingConfirmations.find(row => row.id===pending.id);
  assert.equal(switched.state,'expired');
  assert.equal(switched.expiredReason,'scope_changed');
  await assert.rejects(
    () => restarted.requestConfirmation(back.id,back.scopeId,{kind:'create_project',draftId:draft2.id}),
    {code:'ASSISTANT_DRAFT_EXPIRED'},
  );
});
