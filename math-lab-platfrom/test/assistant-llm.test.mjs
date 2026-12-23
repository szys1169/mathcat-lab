import test from 'node:test';
import assert from 'node:assert/strict';
import {createAssistantModel} from '../src/assistant-llm.mjs';
import {runAssistantTurn} from '../src/assistant-agent-loop.mjs';

test('OpenAI-compatible response streams parse split UTF-8, tool arguments and usage', async () => {
  const messages = [{role:'user',content:'检查'}];
  const config = {baseUrl:'https://offline.invalid/v1',apiKey:'fake',model:'fake-model',timeoutMs:5000};
  const frames = [
    {choices:[{delta:{content:'猫'}}]},
    {choices:[{delta:{tool_calls:[{index:0,id:'call-1',function:{name:'read_project',arguments:'{"id":'}}]}}]},
    {choices:[{delta:{tool_calls:[{index:0,function:{arguments:'"p"}'}}]},finish_reason:'tool_calls'}]},
    {choices:[],usage:{prompt_tokens:12,completion_tokens:4,prompt_tokens_details:{cached_tokens:3}}},
  ];
  const bytes = new TextEncoder().encode(frames.map(row=>'data: '+JSON.stringify(row)+'\r\n\r\n').join('')+'data: [DONE]\r\n\r\n');
  const client = createAssistantModel(config,{fetchImpl:async (url, options)=>{
    assert.equal(url,'https://offline.invalid/v1/chat/completions');
    assert.equal(JSON.parse(options.body).stream,true);
    assert.equal(JSON.parse(options.body).thinking,undefined);
    assert.deepEqual(JSON.parse(options.body).messages,messages);
    assert.equal(options.headers.authorization,'Bearer fake');
    return new Response(new ReadableStream({start(controller){
      for (let i=0;i<bytes.length;i+=2) controller.enqueue(bytes.slice(i,i+2));
      controller.close();
    }}),{headers:{'content-type':'text/event-stream'}});
  }});
  const parts = [];
  for await (const part of client.stream(messages)) parts.push(part);
  assert.deepEqual(parts,[
    {type:'text',text:'猫'},
    {type:'usage',inputTokens:12,outputTokens:4,cachedInputTokens:3},
    {type:'tool_calls',calls:[{id:'call-1',type:'function',function:{name:'read_project',arguments:'{"id":"p"}'}}]},
  ]);
});

test('official DeepSeek endpoint uses non-thinking mode through a complete tool round trip',async ()=>{
  const config = {baseUrl:'https://api.deepseek.com',apiKey:'fixture-key',model:'deepseek-flash',timeoutMs:5000,maxToolCalls:8};
  const requests = [];
  const model = createAssistantModel(config,{fetchImpl:async (url,options)=>{
    assert.equal(url,'https://api.deepseek.com/chat/completions');
    const body = JSON.parse(options.body);
    requests.push(body);
    const first = requests.length===1;
    if(!first && body.thinking?.type!=='disabled') return new Response(null,{status:400});
    const choice = first
      ? {delta:{tool_calls:[{index:0,id:'exact-read',function:{name:'read_project',arguments:'{}'}}]},finish_reason:'tool_calls'}
      : {delta:{content:'已核对精确来源。'},finish_reason:'stop'};
    return new Response('data: '+JSON.stringify({choices:[choice]})+'\n\ndata: [DONE]\n\n');
  }});
  const result = await runAssistantTurn({model,config,system:'只读取当前项目。',scope:{projectId:'p'},
    history:[{role:'user',content:'核对来源'}],emit:()=>{},tools:[{
      name:'read_project',description:'读取项目',parameters:{type:'object'},run:async()=>({key:'source-v2'}),
    }],
  });
  assert.equal(result.content,'已核对精确来源。');
  assert.equal(requests.length,2);
  for(const body of requests) {
    assert.deepEqual(body.thinking,{type:'disabled'});
    assert.equal(body.model,'deepseek-flash');
    assert.ok(!JSON.stringify(body.messages).includes('reasoning_content'));
  }
  assert.deepEqual(requests[1].messages.at(-1),{role:'tool',tool_call_id:'exact-read',content:'{"key":"source-v2"}'});
});
