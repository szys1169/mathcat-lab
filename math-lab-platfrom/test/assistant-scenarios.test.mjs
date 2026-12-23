import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import {PassThrough} from 'node:stream';
import {setTimeout as delay} from 'node:timers/promises';
import {AssistantStore} from '../src/assistant-store.mjs';
import {createAssistantRoutes} from '../src/assistant-routes.mjs';
import {createReadTools} from '../src/assistant-tools-read.mjs';
import {createWriteActions} from '../src/assistant-tools-write.mjs';
import {createWebTools} from '../src/assistant-tools-web.mjs';

test('ten offline research assistant scenarios use scoped tools and explicit confirmations', async t=>{
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'assistant-scenarios-'));
  t.after(()=>fs.rm(root,{force:true,recursive:true}));
  await fs.writeFile(path.join(root,'proof.md'),'A finite geometric sum.');
  const prompt = await fs.readFile(new URL('../prompts/research-assistant.md',import.meta.url),'utf8');
  const sessions = await new AssistantStore(root).load();
  const conversations = new Map([['a','pa'],['b','pb'],['new','new']]);
  const requests = [];
  const observed = [];
  const reference = {memory_id:'experiment',revision:2};
  const ask = {id:'q',run_id:'qa-run',state:'open',revision:1};
  const run = {id:'qa-run',state:'waiting_human',human_question_id:'q',control_epoch:4};
  let releaseOld;
  const old = new Promise(resolve=>releaseOld=resolve);
  const examples = new Map([
    ['澄清题目',[['ask_research_boundaries',{questions:[
      {question:'公比范围？',options:['实数','复数'],reason:'先覆盖常见情形'},
      {question:'证明方法？',options:['归纳法','错位相减']},
    ]}]]],
    ['选择实数，另要求数值验证',[
      ['draft_research_plan',{title:'过早方案',problem:'求和',plan:'忽略精度'}],
      ['ask_research_boundaries',{settled:'实数范围，增加数值验证',questions:[
        {question:'公比范围?',options:['实数','复数']},
        {question:'误差上限？',options:['0.001','0.01'],reason:'核验近似值需要容差'},
      ]}],
    ]],
    ['误差 0.001',[['review_research_boundaries',{summary:'实数范围，数值验证，误差 0.001'}]]],
    ['补充复数输入',[['ask_research_boundaries',{settled:'扩展到复数，误差 0.001',questions:[
      {question:'复数误差如何衡量？',options:['模长','分别比较实部和虚部'],reason:'兼顾实部和虚部'},
    ]}]]],
    ['按模长',[['plain',{}],['review_research_boundaries',{summary:'实数与复数，按模长计算，误差 0.001'}]]],
    ['读材料',[['read_workspace_state',{path:'proof.md'}]]],
    ['讲解链路',[['read_project_snapshot',{}],['read_reasoning_trace',{invocation_id:'call-reuse'}]]],
    ['查网络',[['web_search',{query:'geometric sum'}],['fetch_url',{url:'https://paper.example/sum'}]]],
    ['起草并创建',[['draft_research_plan',{title:'等比数列',problem:'求有限和',plan:'先验证首项，再归纳。'}],
      ['create_project',results=>({draft_id:results[0].draft.id})]]],
    ['启动研究',[['start_run',{duration_seconds:60,mode:'delegated'}]]],
    ['答复提问',[['answer_human_question',{question_id:'q',body:'假设公比不是 1。'}]]],
    ['历史失败实验',[['list_project_memory',{kinds:'experiment'}],
      ['read_memory_body',{memory_id:'experiment',revision:2,offset:0,length:1}],
      ['read_memory_body',{memory_id:'experiment',revision:2,offset:1,length:1}]]],
    ['区分供给与复用',['list','supply','reuse'].map(id=>['read_reasoning_trace',{invocation_id:'call-'+id}])],
    ['追溯撤回',[['read_reasoning_trace',{invocation_id:'call-reuse'}],
      ['read_memory_body',{memory_id:'experiment',revision:2,offset:0,length:2}]]],
    ['B 项目',[]],
  ]);
  const model = {async *stream(messages,{tools}) {
    assert.match(messages[0].content,/推荐选项.*跳过/);
    const last = messages.findLastIndex(message=>message.role==='user');
    const question = messages[last].content;
    if (question==='选择实数，另要求数值验证') {
      assert.ok(!tools.some(row=>row.function.name==='draft_research_plan'));
    }
    if (question==='误差 0.001') assert.match(JSON.stringify(messages),/增加数值验证/);
    if (question==='A_SCOPE_MARKER') {
      await old;
      yield {type:'text',text:'LATE_SCOPE_MARKER'};
      return;
    }
    if (question==='B 项目') assert.doesNotMatch(JSON.stringify(messages),/A_SCOPE_MARKER|假设公比/);
    const results = messages.slice(last).filter(message=>message.role==='tool').map(message=>JSON.parse(message.content));
    const corrected = messages.slice(last).some(message=>message.role==='system' && message.content.includes('工具'));
    const next = examples.get(question)?.[question==='按模长' && corrected ? 1 : results.length];
    if (next?.[0]==='plain') {
      yield {type:'text',text:'提前写下方案。'};
      return;
    }
    if (!next) {
      observed.push({question,results});
      yield {type:'text',text:question==='澄清题目'?'本轮优先核对公比范围。推荐先讨论公比不等于 1，可跳过。':'已查看本场景的资料。'};
      return;
    }
    const [name,args] = next;
    yield {type:'tool_calls',calls:[{id:'call-'+results.length,type:'function',
      function:{name,arguments:JSON.stringify(typeof args==='function'?args(results):args)}}]};
  }};
  const client = {request:async (pathname,{method='GET',body,idempotencyKey}={})=>{
    requests.push({pathname,method,body,idempotencyKey});
    if (method==='POST') {
      assert.ok(idempotencyKey);
      if (pathname.endsWith('/runs')) return {run:{id:'created-run'}};
      if (pathname.endsWith('/answer')) return {command:{id:'answer'}};
      return {project:{id:'new',title:body.title}};
    }
    const route = new URL(pathname,'http://localhost');
    const project = route.pathname.split('/')[5];
    if (pathname.endsWith('/snapshot')) return {project:{id:project,problem_version:1,
      project_control:{revision:1},model_selection:{revision:0},runs:project==='pa'?[run]:[],
      human_questions:project==='pa'?[ask]:[]}};
    if (route.pathname.includes('/reasoning/')) {
      const id = route.pathname.split('/').at(-1);
      return {invocation_id:id,memory_context:{catalog:{visible:true},
        receipts:id.endsWith('list')?[]:[{receipt_id:'receipt',delivery_state:'supplied',reference}],
        reuses:id.endsWith('reuse')?[{reuse_id:'reuse',reference,review_status:'accepted'}]:[],
        facts:id.endsWith('reuse')?[{fact_id:'f',admitted:true,validity:'challenged',sources:[{reuse_id:'reuse',reference}]}]:[]}};
    }
    if (route.pathname.endsWith('/read')) {
      const revision = Number(route.searchParams.get('revision'));
      const offset = Number(route.searchParams.get('offset'));
      const length = Number(route.searchParams.get('length'));
      assert.equal(revision,2);
      return {reference,text:['甲','🙂'].slice(offset,offset+length).join(''),offset,length,total_length:2,
        next_offset:offset+length<2?offset+length:null,source_refs:[{id:'failed-output'}],lifecycle:'withdrawn'};
    }
    return {items:[{...reference,kind:'experiment',title:'未成功的实验'}],catalog_revision:12,next_cursor:null};
  }};
  const writes = createWriteActions({client,sessions,onProjectCreated:async()=>({id:'new'})});
  const config = {missing:[],maxTurns:40,maxToolCalls:8,searchProvider:'tavily',searchApiKey:'fixture'};
  const web = createWebTools(config,{
    resolve:async()=>[{address:'93.184.215.14',family:4}],
    open:async()=>new Response('Geometric sums.',{headers:{'content-type':'text/plain'}}),
    fetchImpl:async()=>Response.json({results:[{url:'https://paper.example/sum',title:'Summation'}]}),
  });
  const runtime = createAssistantRoutes({sessions,model,config,systemPrompt:prompt,workspaceStore:{
    listWorkspaces:()=>[{id:'w',path:root}],
    getConversation:id=>conversations.has(id)?{id,workspaceId:'w',researchProjectId:conversations.get(id)}:null,
  },toolsFor:(_scope,{emit})=>[...createReadTools({client}),...web,...writes.tools(emit)],confirmAction:writes.confirm});
  t.after(()=>runtime.close());
  const base = '/api/assistant';
  async function call(method,pathname,body,res={}) {
    let outgoing;
    const url = new URL(base+pathname,'http://localhost');
    assert.equal(await runtime.route({req:{method,headers:{}},res,url,pathname:url.pathname,
      readBody:async()=>body,sendJson:(_res,status,data)=>outgoing={status,data}}),true);
    return outgoing;
  }
  const open = async conversationId=>(await call('POST','/sessions',{workspaceId:'w',conversationId})).data.session;
  async function submit(scope,text,{wait=true,boundary}={}) {
    const sink = new PassThrough();
    sink.writeHead = ()=>{};
    sink.flushHeaders = ()=>{};
    let output = '';
    sink.on('data',chunk=>output+=chunk);
    await call('GET','/stream?'+new URLSearchParams({sessionId:scope.id,scopeId:scope.scopeId}),undefined,sink);
    const sent = await call('POST','/sessions/'+scope.id+'/messages',{scopeId:scope.scopeId,text,boundary});
    assert.equal(sent.status,202);
    for (let i=0;i<200;i++) {
      if (output.includes(wait?'event: turn.completed':'event: turn.started')) {
        if (wait) sink.destroy();
        return output;
      }
      if (output.includes('event: turn.failed')) assert.fail(output);
      await delay(5);
    }
    assert.fail('Timed out awaiting assistant events');
  }
  async function confirm(scope,kind) {
    const card = sessions.read(scope.id,scope.scopeId).pendingConfirmations.find(item=>item.kind===kind&&item.state==='pending');
    assert.ok(card);
    const response = await call('POST','/confirmations/'+card.id,{sessionId:scope.id,scopeId:scope.scopeId,decision:'confirm'});
    assert.equal(response.data.confirmation.state,'confirmed');
  }
  let scope = await open('a');
  const boundary = await submit(scope,'澄清题目');
  assert.match(boundary,/"status":"questions"/);
  assert.match(boundary,/错位相减/);
  assert.doesNotMatch(boundary,/本轮优先核对/);
  const latest = ()=>sessions.read(scope.id,scope.scopeId).turns.at(-1).toolCalls.at(-1).result;
  assert.equal(latest().round,1);
  const firstId = latest().roundId;
  const reply = (text,action='answer')=>submit(scope,text,{boundary:{roundId:latest().roundId,action}});
  await reply('选择实数，另要求数值验证');
  assert.equal(latest().round,2);
  assert.equal(latest().questions[0].question,'误差上限？');
  assert.equal(sessions.read(scope.id,scope.scopeId).drafts.length,0);
  await reply('误差 0.001');
  assert.equal(latest().status,'review');
  assert.equal((await call('POST','/sessions/'+scope.id+'/messages',{
    scopeId:scope.scopeId,text:'过期回答',boundary:{roundId:firstId,action:'confirm'},
  })).status,409);
  await reply('补充复数输入','revise');
  assert.equal(latest().round,3);
  assert.doesNotMatch(await reply('按模长'),/提前写下方案/);
  assert.equal(latest().status,'review');
  assert.equal(sessions.read(scope.id,scope.scopeId).pendingConfirmations.length,0);
  await reply('起草并创建','confirm');
  assert.match(sessions.read(scope.id,scope.scopeId).pendingConfirmations[0].body.problem,/按模长计算，误差 0.001/);
  await submit(scope,'读材料');
  assert.match(observed.at(-1).results[0].text,/finite geometric sum/);
  await submit(scope,'讲解链路');
  assert.equal(observed.at(-1).results[1].invocation_id,'call-reuse');
  await submit(scope,'查网络');
  assert.equal(observed.at(-1).results[0].sources[0].href,'https://paper.example/sum');
  assert.equal(requests.filter(row=>row.method==='POST').length,0);
  await confirm(scope,'create_project');
  scope = await open('new');
  await submit(scope,'启动研究');
  assert.equal(requests.filter(row=>row.method==='POST').length,1);
  await confirm(scope,'start_run');
  scope = await open('a');
  await submit(scope,'答复提问');
  assert.equal(requests.filter(row=>row.method==='POST').length,2);
  await confirm(scope,'answer_human_question');
  assert.deepEqual(requests.at(-1).body,{
    body:'假设公比不是 1。',run_id:'qa-run',expected_revision:1,
    expected_versions:{problem_version:1,control_epoch:4},
  });
  await submit(scope,'历史失败实验');
  assert.deepEqual(observed.at(-1).results.slice(1).map(row=>row.text),['甲','🙂']);
  await submit(scope,'区分供给与复用');
  assert.deepEqual(observed.at(-1).results.map(row=>[row.memory_context.receipts.length,row.memory_context.reuses.length]),
    [[0,0],[1,0],[1,1]]);
  await submit(scope,'追溯撤回');
  assert.equal(observed.at(-1).results[0].memory_context.facts[0].validity,'challenged');
  assert.equal(observed.at(-1).results[1].reference.revision,2);
  await submit(scope,'A_SCOPE_MARKER',{wait:false});
  const alternate = await open('b');
  releaseOld();
  assert.equal(alternate.id,scope.id);
  assert.deepEqual(alternate.turns,[]);
  assert.deepEqual(alternate.pendingConfirmations,[]);
  assert.doesNotMatch(await submit(alternate,'B 项目'),/LATE_SCOPE_MARKER|A_SCOPE_MARKER/);
  assert.equal((await call('GET','/sessions/'+scope.id+'?scopeId='+scope.scopeId)).status,409);
  assert.equal(requests.filter(row=>row.method==='POST').length,3);
  scope = alternate;
  await submit(scope,'澄清题目');
  assert.equal(latest().round,1);
  assert.match(await reply('结束本次澄清','stop'),/已结束本次澄清/);
  await submit(scope,'澄清题目');
  assert.equal(latest().round,1);
});
