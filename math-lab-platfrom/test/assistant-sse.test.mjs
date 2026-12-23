import test from 'node:test';
import assert from 'node:assert/strict';
import {PassThrough} from 'node:stream';
import {AssistantStreams} from '../src/assistant-sse.mjs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {AssistantStore} from '../src/assistant-store.mjs';
import {createAssistantRoutes} from '../src/assistant-routes.mjs';

function response() {
  const stream = new PassThrough();
  stream.writeHead = (status,headers) => Object.assign(stream,{status,headers});
  stream.flushHeaders = () => {};
  return stream;
}

test('SSE frames arrive in order, reconnect only replays missed events and scope close ends the stream', async () => {
  const streams = new AssistantStreams();
  const scope = {id:'session',scopeId:'project-generation'};
  const first = response();
  let output = '';
  first.on('data',chunk=>output+=chunk);
  streams.attach(scope,first);
  assert.match(first.headers['content-type'], /text\/event-stream/);
  assert.equal(first.headers['cache-control'],'no-store');
  streams.publish(scope,'turn.started',{turnId:'t'});
  streams.publish(scope,'message.delta',{turnId:'t',text:'part'});
  assert.ok(output.indexOf('event: session.ready') < output.indexOf('event: turn.started'));
  assert.ok(output.indexOf('event: turn.started') < output.indexOf('event: message.delta'));
  first.destroy();
  await new Promise(resolve=>first.on('close',resolve));
  const second = response();
  let replay = '';
  second.on('data',chunk=>replay+=chunk);
  streams.attach(scope,second,{lastEventId:'1'});
  assert.doesNotMatch(replay,/event: turn.started/);
  assert.match(replay,/id: 2\nevent: message.delta/);
  streams.close(scope);
  assert.equal(second.writableEnded,true);
});

test('assistant HTTP routes use the server conversation project and expose missing model configuration', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-route-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const sessions = await new AssistantStore(root).load();
  const runtime = createAssistantRoutes({sessions,config:{missing:['ASSISTANT_API_KEY']},workspaceStore:{
    listWorkspaces:()=>[{id:'w'}],
    getConversation:id=>id==='c'?{id,workspaceId:'w',researchProjectId:'server-project'}:null,
  }});
  async function post(pathname,body) {
    let result;
    const url = new URL(pathname,'http://localhost');
    const handled = await runtime.route({req:{method:'POST',headers:{}},res:{},url,pathname,
      readBody:async()=>body,sendJson:(_res,status,data)=>{result={status,data};}});
    assert.equal(handled,true);
    return result;
  }
  const opened = await post('/api/assistant/sessions',{workspaceId:'w',conversationId:'c'});
  assert.equal(opened.status,200);
  assert.equal(opened.data.session.projectId,'server-project');
  assert.deepEqual(opened.data.configuration.missing,['ASSISTANT_API_KEY']);
  const rejected = await post('/api/assistant/sessions',{workspaceId:'w',conversationId:'unknown'});
  assert.equal(rejected.status,404);
  const {id,scopeId} = opened.data.session;
  const sent = await post('/api/assistant/sessions/'+id+'/messages',{scopeId,text:'Hello'});
  assert.equal(sent.status,503);
  assert.equal(sent.data.error.code,'ASSISTANT_NOT_CONFIGURED');
  assert.deepEqual(sessions.read(id,scopeId).turns,[]);
});

test('reopening the assistant replays an interrupted display from the session snapshot', async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-reopen-'));
  const sessions = await new AssistantStore(root).load();
  const firstDelta = Promise.withResolvers();
  const finish = Promise.withResolvers();
  const runtime = createAssistantRoutes({sessions,config:{missing:[],maxTurns:40,maxToolCalls:8},
    workspaceStore:{listWorkspaces:()=>[{id:'w'}]},model:{async *stream() {
      yield {type:'text',text:'第一段'};
      firstDelta.resolve();
      await finish.promise;
      yield {type:'text',text:'第二段'};
    }},
  });
  t.after(async()=>{finish.resolve();runtime.close();await fs.rm(root,{recursive:true,force:true});});
  async function post(pathname,body) {
    let result;
    await runtime.route({req:{method:'POST',headers:{}},res:{},url:new URL(pathname,'http://localhost'),pathname,
      readBody:async()=>body,sendJson:(_res,status,data)=>{result={status,...data};}});
    return result;
  }
  const {session} = await post('/api/assistant/sessions',{workspaceId:'w'});
  const {turn,status} = await post('/api/assistant/sessions/'+session.id+'/messages',{scopeId:session.scopeId,text:'开始'});
  assert.equal(status,202);
  await firstDelta.promise;
  const opened = await post('/api/assistant/sessions',{workspaceId:'w'});
  const res = response();
  let output = '';
  const completed = Promise.withResolvers();
  res.on('data',chunk=>{
    output += chunk;
    if(output.includes('event: turn.completed')) completed.resolve();
  });
  const query = new URLSearchParams({sessionId:session.id,scopeId:session.scopeId});
  if (opened.streamCursor!==undefined) query.set('after',opened.streamCursor);
  await runtime.route({req:{method:'GET',headers:{}},res,url:new URL('/api/assistant/stream?'+query,'http://localhost'),
    pathname:'/api/assistant/stream'});
  finish.resolve();
  const timeout = setTimeout(()=>completed.reject(new Error('Missing completed turn')),2000);
  await completed.promise.finally(()=>clearTimeout(timeout));
  assert.equal(opened.turnActive,true);
  assert.equal(opened.session.turns[0].id,turn.id);
  assert.match(output,/event: turn.started/);
  assert.ok(output.indexOf('第一段')>0 && output.indexOf('第一段')<output.indexOf('第二段'));
  assert.match(output,/event: turn.completed\ndata: .*第一段第二段/);
});
