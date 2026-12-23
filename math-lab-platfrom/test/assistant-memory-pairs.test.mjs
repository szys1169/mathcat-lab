import {runAssistantTurn} from '../src/assistant-agent-loop.mjs';
import test from 'node:test';
import assert from 'node:assert/strict';
import {createReadTools} from '../src/assistant-tools-read.mjs';
import {ResearchV2Client} from '../src/research-v2-client.mjs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

test('paired replay measures complete evidence delivered to the assistant in one read',async t=>{
  const pairs = await replay(t);
  assert.equal(pairs.length,12);
  for (const pair of pairs) {
    assert.equal(pair.memory,true);
    assert.equal(pair.local,true);
    assert.equal(pair.artifact,pair.offset<24000);
    assert.equal(pair.memoryChars,256);
  }
  console.table(pairs);
});

// Capture exactly what is returned to the model, before any answer generation.
async function observe(tools,name,input,question) {
  let received;
  const model = {async *stream(messages) {
    const result = messages.find(message=>message.role==='tool');
    if (result) {
      received = JSON.parse(result.content);
      return;
    }
    yield {type:'tool_calls',calls:[{id:'one',type:'function',function:{name,arguments:JSON.stringify(input)}}]};
  }};
  await runAssistantTurn({model,tools,scope:{projectId:'p'},emit:()=>{},config:{maxToolCalls:1},
    system:'Quote the requested evidence.',history:[{role:'user',content:question}]});
  assert.equal(received?.error,undefined);
  return received.text;
}

async function replay(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(),'memory-pairs-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const tokenFile = path.join(root,'test-token');
  await fs.writeFile(tokenFile,'offline-only');
  const results = [];
  for (const [kind,question,record] of [
    ['lemma','When does the division step apply?','Lemma L7: divide by x only for x != 0. Handle x=0 separately.'],
    ['source','Which domain does the source specify?','Appendix B, line 8: sum r^n for n>=0 equals 1/(1-r) only for |r|<1.'],
    ['run','What falsified the primality conjecture?','Run 37: seed 17, n=9, 2^9-1=511=7*73. Reject primality.'],
  ]) {
    for (const offset of [0,16_384,32_768,65_280]) {
      const filler = 'unrelated notes '.repeat(4096);
      const body = filler.slice(0,offset)+record+filler.slice(offset+record.length);
      const client = new ResearchV2Client({tokenFile,fetchImpl:async (url,options)=>{
        assert.equal(options.method,'GET');
        const {pathname,searchParams:q} = new URL(url);
        if (pathname.endsWith('/artifacts/a/content')) return new Response(body);
        assert.ok(pathname.endsWith('/memory/m/read'));
        const start = Number(q.get('offset'));
        const length = Number(q.get('length'));
        assert.equal(q.get('revision'),'2');
        return Response.json({reference:{memory_id:'m',revision:2},text:body.slice(start,start+length),
          offset:start,length,total_length:body.length,next_offset:start+length<body.length?start+length:null,
          source_refs:[{id:'a'}],lifecycle:'active'});
      }});
      const tools = createReadTools({client});
      const prompt = question+' Source a / m v2, offset '+offset+', length 256.';
      const plain = await observe(tools,'read_artifact',{artifact_id:'a'},prompt);
      const indexed = await observe(tools,'read_memory_body',{memory_id:'m',revision:2,offset,length:256},prompt);
      const local = body.slice(offset,offset+256);
      assert.equal(indexed,local);
      results.push({kind,offset,artifact:plain.includes(record),memory:indexed.includes(record),
        local:local.includes(record),artifactChars:plain.length,memoryChars:indexed.length});
    }
  }
  return results;
}
