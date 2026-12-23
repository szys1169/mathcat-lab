import test from 'node:test';
import assert from 'node:assert/strict';
import {createWebTools} from '../src/assistant-tools-web.mjs';
import {setTimeout as delay} from 'node:timers/promises';

test('URL fetch pins a verified address, rejects private routes and only returns bounded page text', async () => {
  const outbound = [];
  const tools = createWebTools({},{
    resolve:async hostname=>[{address:hostname==='private.example'?'10.0.0.1':'93.184.215.14',family:4}],
    open:async (url,address)=>{
      outbound.push([url.href,address.address]);
      if (url.pathname==='/redirect') return new Response('',{status:302,headers:{location:'http://[::ffff:127.0.0.1]/'}});
      return new Response('<h1>Finite sums</h1><script>script sentinel</script>'+'a'.repeat(2_100_000),
        {headers:{'content-type':'text/html; charset=utf-8'}});
    },
  });
  const fetchUrl = tools.find(tool=>tool.name==='fetch_url');
  for (const url of ['file:///etc/hosts','http://127.0.0.1/','http://private.example/','https://paper.example/redirect']) {
    await assert.rejects(()=>fetchUrl.run({url},{}),{code:'ASSISTANT_WEB_ADDRESS_DENIED'});
  }
  const result = await fetchUrl.run({url:'https://paper.example/'},{});
  assert.deepEqual(outbound,[['https://paper.example/redirect','93.184.215.14'],['https://paper.example/','93.184.215.14']]);
  assert.match(result.text,/Finite sums/);
  assert.doesNotMatch(result.text,/<h1>|script sentinel/);
  assert.equal(result.truncated,true);
  assert.equal(result.sources[0].href,'https://paper.example/');
});

test('Tavily is optional and theorem lookup fails explicitly without inventing references', async () => {
  const disabled = createWebTools({}).find(tool=>tool.name==='web_search');
  assert.equal((await disabled.run({query:'finite sums'},{})).mode,'known_urls_only');
  const calls = [];
  const tools = createWebTools({searchProvider:'tavily',searchApiKey:'fixture-key'},{fetchImpl:async (url,options)=>{
    calls.push({url,options});
    if (url.includes('tavily')) return Response.json({results:[{
      title:'Summation',url:'https://paper.example/sums',content:'A finite sum identity.',
    }]});
    return new Response('',{status:503});
  }});
  const search = await tools.find(tool=>tool.name==='web_search').run({query:'finite sums'},{});
  assert.equal(calls[0].url,'https://api.tavily.com/search');
  assert.equal(calls[0].options.headers.authorization,'Bearer fixture-key');
  assert.equal(search.sources[0].href,'https://paper.example/sums');
  const theorems = await tools.find(tool=>tool.name==='search_theorems').run({query:'A finite sum identity'},{});
  assert.equal(calls[1].url,'https://leansearch.net/thm/search');
  assert.equal(theorems.status,'inconclusive');
  assert.deepEqual(theorems.results,[]);
});

test('known URL read times out while resolving the host and opens no connection', async () => {
  const tool = createWebTools({}, {timeoutMs:10,
    resolve:()=>delay(100).then(()=>[{address:'93.184.215.14',family:4}]),
    open:()=>assert.fail('a timed out hostname must not open a connection'),
  }).find(item=>item.name==='fetch_url');
  await assert.rejects(()=>tool.run({url:'https://paper.example/'},{}),{code:'ASSISTANT_WEB_TIMEOUT',status:504});
});
