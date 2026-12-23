import assert from 'node:assert/strict';
import http from 'node:http';

const modelName = 'assistant-offline-model';
const key = 'assistant-offline-fixture-key';
const planTitle = '隔离验收项目';

export async function startAssistantProvider() {
  const failures = [];
  const server = http.createServer(async (req,res)=>{
    try {
      assert.equal(req.url,'/v1/chat/completions');
      assert.equal(req.headers.authorization,'Bearer '+key);
      let raw = '';
      for await (const chunk of req) raw += chunk;
      const body = JSON.parse(raw);
      assert.equal(body.model,modelName);
      assert.equal(body.stream,true);
      const latest = body.messages.findLastIndex(row=>row.role==='user');
      const prompt = body.messages[latest].content;
      const results = body.messages.slice(latest).filter(row=>row.role==='tool').map(row=>JSON.parse(row.content));
      let tool, args, answer;
      if (prompt==='超时后重试') {
        const attempts = body.messages.filter(row=>row.role==='user'&&row.content===prompt).length;
        if (attempts===1) return;
        answer = '重试成功。';
      } else if (prompt==='确认边界') {
        tool = 'ask_research_boundaries';
        args = {questions:[{question:'研究对象？',options:['有限等比和','无穷级数'],reason:'先处理有限项'}]};
      } else if (prompt==='有限等比和，包含特殊值') {
        assert.ok(!body.tools.some(row=>row.function.name==='draft_research_plan'));
        tool = 'ask_research_boundaries';
        args = {settled:'有限等比和，核对特殊值',questions:[{question:'如何核验特殊值？',options:['逐项代入','分类讨论']}]};
      } else if (prompt==='逐项代入') {
        assert.match(JSON.stringify(body.messages),/有限等比和，包含特殊值/);
        tool = 'review_research_boundaries';
        args = {summary:'有限等比和，特殊值逐项代入。'};
      } else if (prompt==='起草项目') {
        if (!results.length) {
          tool = 'draft_research_plan';
          args = {title:planTitle,problem:'有限等比和',plan:'核验边界，再用归纳法。'};
        } else if (results.length===1) {
          tool = 'create_project';
          args = {draft_id:results[0].draft.id};
        } else {
          assert.equal(results[1].confirmation.state,'pending');
          answer = '请确认隔离验收项目。';
        }
      } else if (prompt==='读取精确原文') {
        if (!results.length) {
          tool = 'list_project_memory';
          args = {kinds:'material'};
        } else if (results.length===1) {
          const item = results[0].items.find(row=>row.title==='offline-original.txt');
          assert.ok(item);
          tool = 'read_memory_body';
          args = {memory_id:item.memory_id,revision:item.revision,offset:1,length:1};
        } else {
          assert.equal(results[1].text,'🙂');
          assert.equal(results[1].reference.revision,results[0].items[0].revision);
          answer = '精确分片为 🙂。';
        }
      } else throw new Error('Unexpected offline prompt ' + prompt);
      res.writeHead(200,{'content-type':'text/event-stream'});
      const frame = value=>res.write('data: '+JSON.stringify(value)+'\n\n');
      if (tool) {
        assert.ok(body.tools.some(row=>row.function.name===tool));
        frame({choices:[{delta:{tool_calls:[{index:0,id:'tool-'+results.length,
          function:{name:tool,arguments:JSON.stringify(args)}}]},finish_reason:'tool_calls'}]});
      } else {
        frame({choices:[{delta:{content:answer.slice(0,3)}}]});
        frame({choices:[{delta:{content:answer.slice(3)},finish_reason:'stop'}]});
      }
      frame({usage:{prompt_tokens:10,completion_tokens:2}});
      res.end('data: [DONE]\n\n');
    } catch(error) {
      failures.push(error);
      res.destroy();
    }
  });
  await new Promise((resolve,reject)=>{
    server.once('error',reject);
    server.listen(0,'127.0.0.1',resolve);
  });
  return {
    env:{ASSISTANT_BASE_URL:'http://127.0.0.1:'+server.address().port+'/v1',
      ASSISTANT_API_KEY:key,ASSISTANT_MODEL:modelName,ASSISTANT_SEARCH_API_KEY:'',
      ASSISTANT_TIMEOUT_MS:'2000',ASSISTANT_MAX_TOOL_CALLS_PER_TURN:'8',ASSISTANT_MAX_TURNS_PER_SESSION:'40'},
    check(){assert.deepEqual(failures,[]);},
    close(){
      server.closeAllConnections();
      return new Promise(resolve=>server.close(resolve));
    },
  };
}

export async function verifyAssistantHttp({web,provider,receipt}) {
  const api = '/api/assistant';
  const research = '/api/v2/research/projects';
  async function json(path,{body,status=200,key}={}) {
    const response = await fetch(web+path,{signal:AbortSignal.timeout(10_000),method:body?'POST':'GET',
      headers:{...(body&&{'content-type':'application/json'}),...(key&&{'idempotency-key':key})},
      body:body&&JSON.stringify(body)});
    const value = await response.json();
    assert.equal(response.status,status,JSON.stringify(value));
    return value;
  }
  async function bind(workspaceId,conversationId) {
    const {configuration,session} = await json(api+'/sessions',{body:{workspaceId,conversationId}});
    assert.equal(configuration.configured,true);
    return session;
  }
  async function turn(session,text,{expectedFailure,modelRequests=3,reply,cardOnly=false}={}) {
    const signal = AbortSignal.timeout(10_000);
    const query = new URLSearchParams({sessionId:session.id,scopeId:session.scopeId});
    const stream = await fetch(web+api+'/stream?'+query,{signal});
    assert.equal(stream.status,200);
    assert.match(stream.headers.get('content-type'),/^text\/event-stream/);
    const reader = stream.body.pipeThrough(new TextDecoderStream()).getReader();
    const events = [];
    let buffer = '';
    try {
      await json(api+'/sessions/'+session.id+'/messages',{
        status:202,body:{scopeId:session.scopeId,text,boundary:reply},
      });
      while (true) {
        const chunk = await reader.read();
        if (chunk.done) break;
        buffer += chunk.value;
        let boundary;
        while ((boundary = buffer.indexOf('\n\n')) >= 0) {
          const frame = buffer.slice(0,boundary);
          buffer = buffer.slice(boundary+2);
          const type = frame.match(/^event: (.*)$/m)?.[1];
          const data = frame.match(/^data: (.*)$/m)?.[1];
          if (!type || !data) continue;
          const payload = JSON.parse(data);
          events.push({type,payload});
          if (type==='turn.failed') {
            provider.check();
            if(expectedFailure) {
              assert.equal(payload.error.code,expectedFailure);
              assert.equal(payload.error.retryable,true);
              return {failure:payload.error};
            }
            assert.fail(JSON.stringify(payload));
          }
          if (type==='turn.completed') {
            assert.equal(expectedFailure,undefined);
            assert.equal(events[0].type,'session.ready');
            assert.equal(payload.turn.usage.inputTokens,10*modelRequests);
            assert.equal(payload.turn.usage.outputTokens,2*modelRequests);
            assert.equal(events.filter(row=>row.type==='message.delta').length,cardOnly?0:2);
            return {events,turn:payload.turn};
          }
        }
      }
      assert.fail('Assistant interrupted the SSE stream');
    } finally {
      await reader.cancel().catch(()=>{});
    }
  }

  const workspace = await json('/api/workspaces/create',{body:{name:'offline-assistant'},status:201});
  const session = await bind(workspace.id);
  const drafted = await turn(session,'起草项目');
  const card = drafted.events.find(row=>row.type==='confirmation.requested')?.payload.confirmation;
  assert.equal(card?.kind,'create_project');
  assert.match(card.summary,/归纳法/);
  assert.deepEqual((await json(research)).projects,[]);
  const confirmationBody = {sessionId:session.id,scopeId:session.scopeId,decision:'confirm'};
  const id = api+'/confirmations/'+card.id;
  const {confirmation} = await json(id,{body:confirmationBody});
  const replay = await json(id,{body:confirmationBody});
  assert.deepEqual(replay.confirmation.result,confirmation.result);
  const {projectId,conversationId} = confirmation.result;
  assert.ok(conversationId);
  assert.equal((await json(research)).projects.length,1);
  receipt.checks.push('assistant confirmation creates and binds one real kernel project, duplicate confirm is idempotent');

  const prefix = research+'/'+projectId;
  await json(prefix+'/material-imports',{status:201,key:'offline-assistant-import',
    body:{filename:'offline-original.txt',content:'甲🙂乙',media_type:'text/plain'}});
  const catalog = await json(prefix+'/memory');
  const entry = catalog.items.find(row=>row.title==='offline-original.txt');
  assert.ok(entry);
  await json(prefix+'/memory/'+entry.memory_id+'/prepare',{key:'offline-assistant-prepare',
    body:{revision:entry.revision,expected_catalog_revision:catalog.catalog_revision}});
  const before = (await json(prefix+'/snapshot')).project;
  const projectSession = await bind(workspace.id,conversationId);
  assert.equal(projectSession.projectId,projectId);
  assert.equal(projectSession.id,session.id);
  assert.deepEqual(projectSession.turns,[]);
  const oldScope = await json(api+'/sessions/'+session.id+'?'+new URLSearchParams({scopeId:session.scopeId}),{status:409});
  assert.equal(oldScope.error.code,'ASSISTANT_SCOPE_CHANGED');
  const read = await turn(projectSession,'读取精确原文');
  assert.equal(read.turn.content,'精确分片为 🙂。');
  const reads = read.events.filter(row=>row.type==='tool.completed');
  assert.deepEqual(reads.map(row=>row.payload.name),['list_project_memory','read_memory_body']);
  const after = (await json(prefix+'/snapshot')).project;
  for (const field of ['revision','event_cursor','memory_requests','memory_read_receipts','runs']) {
    assert.deepEqual(after[field],before[field],field);
  }
  assert.deepEqual(after.runs,[]);
  provider.check();
  receipt.checks.push('assistant streams exact Unicode Memory evidence from the real kernel without state changes');

  const timeoutWorkspace = await json('/api/workspaces/create',{body:{name:'offline-timeout'},status:201});
  const timeoutSession = await bind(timeoutWorkspace.id);
  const [,unaffected] = await Promise.all([
    turn(timeoutSession,'超时后重试',{expectedFailure:'ASSISTANT_TIMEOUT'}),
    turn(projectSession,'读取精确原文'),
  ]);
  assert.equal(unaffected.turn.content,'精确分片为 🙂。');
  assert.equal((await turn(timeoutSession,'超时后重试',{modelRequests:1})).turn.content,'重试成功。');
  receipt.checks.push('assistant provider timeout is retryable and leaves a separate workspace responsive');

  // The smoke server uses a deliberately absent Codex binary. Only verify admission, never inference.
  const step = (text,card,action)=>turn(timeoutSession,text,{modelRequests:1,cardOnly:true,
    reply:card?{roundId:card.roundId,action}:undefined});
  const first = (await step('确认边界')).turn.toolCalls[0].result;
  const second = (await step('有限等比和，包含特殊值',first,'answer')).turn.toolCalls[0].result;
  assert.equal(second.round,2);
  assert.equal(second.questions[0].question,'如何核验特殊值？');
  const review = (await step('逐项代入',second,'answer')).turn.toolCalls[0].result;
  assert.equal(review.status,'review');
  assert.equal((await bind(timeoutWorkspace.id)).pendingConfirmations.length,0);
  const proposed = await step('起草项目',review,'confirm');
  receipt.checks.push('follow-up choices and review precede the first actionable plan');
  const pending = proposed.events.find(row=>row.type==='confirmation.requested').payload.confirmation;
  const launch = ()=>json(api+'/confirmations/'+pending.id,{body:{
    sessionId:timeoutSession.id,scopeId:timeoutSession.scopeId,decision:'confirm',
    start:{mode:'collaborative',duration_seconds:180},
  }});
  const [opened,duplicate] = await Promise.all([launch(),launch()]);
  assert.deepEqual(opened.confirmation.result,duplicate.confirmation.result);
  const result = opened.confirmation.result;
  assert.ok(result?.runId,JSON.stringify(opened));
  const launched = (await json(research+'/'+result.projectId+'/snapshot')).project;
  const sent = '有限等比和\n\n研究方案\n已确认的研究边界\n有限等比和，特殊值逐项代入。\n\n执行步骤\n核验边界，再用归纳法。';
  assert.equal(launched.problem_spec.original_input,sent);
  assert.equal(launched.runs.length,1);
  assert.equal(launched.runs[0].id,result.runId);
  assert.equal(launched.runs[0].limits.duration_seconds,180);
  assert.equal(launched.runs[0].mode,'collaborative');
  const conversation = await json('/api/conversations/'+result.conversationId);
  assert.equal(conversation.messages[0].content,sent);
  assert.equal(conversation.researchRunId,result.runId);
  receipt.checks.push('one plan click sends the full draft to chat and kernel and starts one run even on duplicate submission');
}
