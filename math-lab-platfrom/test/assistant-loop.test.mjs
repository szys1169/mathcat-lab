import test from 'node:test';
import assert from 'node:assert/strict';
import {runAssistantTurn} from '../src/assistant-agent-loop.mjs';

test('a tool outcome is returned to the model and the same turn reports usage and streams the answer', async () => {
  const events = [];
  const calls = [];
  const model = {async *stream(messages) {
    calls.push(structuredClone(messages));
    if (calls.length === 1) {
      yield {type:'usage',inputTokens:10,outputTokens:2,cachedInputTokens:1};
      yield {type:'tool_calls',calls:[{id:'read',type:'function',function:{name:'read_project',arguments:'{}'}}]};
    } else {
      yield {type:'text',text:'Proof review pending.'};
      yield {type:'usage',inputTokens:5,outputTokens:3,cachedInputTokens:0};
    }
  }};
  const tools = [{name:'read_project',description:'Read one project',parameters:{type:'object'},
    run:async (_input,scope)=>({title:'p',projectId:scope.projectId,sources:[{kind:'project',id:'p'}]})}];
  const result = await runAssistantTurn({model,tools,config:{maxToolCalls:8},system:'Read the project.',
    history:[{role:'user',content:'How is the project doing?'}],scope:{workspaceId:'w',projectId:'p'},
    emit:(type,value)=>events.push([type,value])});
  assert.ok(calls[0][0].content.includes('"workspaceId":"w","projectId":"p"'));
  assert.equal(result.content,'Proof review pending.');
  assert.deepEqual(result.usage,{inputTokens:15,outputTokens:5,cachedInputTokens:1,costEstimate:null});
  assert.deepEqual(result.sources,[{kind:'project',id:'p'}]);
  assert.equal(JSON.parse(calls[1].at(-1).content).projectId,'p');
  assert.equal(calls[1].at(-1).tool_call_id,'read');
  assert.deepEqual(events.map(([type])=>type),['usage.updated','tool.started','tool.completed','message.delta','usage.updated']);
});

test('tool budget stops extra dispatch and reports unexamined results to the model and the user', async () => {
  let rounds = 0;
  let executed = 0;
  const messagesByRound = [];
  const streams = [];
  const model = {async *stream(messages,options) {
    rounds++;
    messagesByRound.push(structuredClone(messages));
    streams.push(options.tools.length);
    if (rounds===1) {
      yield {type:'tool_calls',calls:['a','b'].map(id=>({id,type:'function',function:{name:'read',arguments:'{}'}}))};
    } else yield {type:'text',text:'One page was read.'};
  }};
  const result = await runAssistantTurn({model,config:{maxToolCalls:1},system:'Assess progress.',
    scope:{},history:[{role:'user',content:'Show progress'}],
    tools:[{name:'read',run:async()=>{executed++;return {ok:true};}}],emit:()=>{}});
  assert.equal(executed,1);
  assert.deepEqual(streams,[1,0]);
  assert.match(JSON.stringify(messagesByRound[1]),/ASSISTANT_TOOL_LIMIT/);
  assert.match(result.content,/未读/);
});

test('old questions stay outside system instructions and recent history fits the message budget',async ()=>{
  const model={async *stream(messages) {
    assert.doesNotMatch(messages[0].content,/OLD_USER_TEXT/);
    assert.match(messages[1].content,/较早对话摘要.*OLD_USER_TEXT/s);
    assert.ok(JSON.stringify(messages).length<=120000);
    assert.equal(messages.at(-1).content,'new question');
    yield {type:'text',text:'done'};
  }};
  const history = Array.from({length:22},(_,i)=>({role:'user',content:i===21?'new question':i<2?'OLD_USER_TEXT':'x'.repeat(5000)}));
  await runAssistantTurn({model,config:{maxToolCalls:8},system:'Read.',scope:{},history,emit:()=>{}});
});

test('history beyond the excerpt budget is counted and reported instead of disappearing silently', async () => {
  let summary = '';
  let reported = null;
  const model = {async *stream(messages) {
    summary = messages[1].content;
    yield {type:'text',text:'done'};
  }};
  const history = [
    ...Array.from({length:40},(_,i)=>({role:i%2?'assistant':'user',content:'old '+i})),
    ...Array.from({length:21},(_,i)=>({role:'user',content:'recent '+i})),
    {role:'user',content:'new question'},
  ];
  const result = await runAssistantTurn({model,config:{maxToolCalls:8},system:'Read.',scope:{},history,emit:()=>{}});
  reported = summary.match(/另有 (\d+) 条更早消息未纳入本轮上下文/);
  assert.match(summary,/较早对话摘要/);
  assert.ok(reported, 'the summary must state how many older messages were dropped');
  assert.ok(Number(reported[1])>0);
  assert.equal(result.contextDropped,Number(reported[1]));
  assert.doesNotMatch(summary,/old 0\b/);
});
