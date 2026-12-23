import test from 'node:test';
import assert from 'node:assert/strict';
import {renderMemoryAttribution} from '../public/assistant-attribution.js';

test('attribution preserves the historical version and separates supply, reuse and challenged Fact', ()=>{
  const reference = {memory_id:'material',revision:2};
  const html = renderMemoryAttribution('p',{
    catalog:{visible:true,references:[{memory_id:'material',revision:3}]},
    requests:[{request_id:'request',state:'supplied',request_invocation_id:'request-call',reference}],
    receipts:[{receipt_id:'receipt',delivery_state:'supplied',supply_invocation_id:'supply-call',reference}],
    reuses:[{reuse_id:'reuse',reuse_invocation_id:'reuse-call',host_status:'eligible',review_status:'pending',reference}],
    facts:[{fact_id:'fact',admitted:true,validity:'challenged',sources:[{reuse_id:'reuse',reference}]}],
  });
  for (const expected of [/目录可见/,/已供给/,/显式复用/,/审核待定/,/Fact 已准入/,/存在争议/,
    /reasoning\/request-call/,/reasoning\/supply-call/,/memory\/material\/read\?revision=2/,/v3/]) {
    assert.match(html,expected);
  }
  const sparse = renderMemoryAttribution('p',{receipts:[{receipt_id:'r',delivery_state:'supplied',reference}]});
  assert.match(sparse,/已供给/);
  assert.match(sparse,/显式复用未知/);
  assert.match(sparse,/Fact 准入未知/);
});

test('a superseded invocation shows the status and its receipt as historical in the sidebar',()=>{
  const html = renderMemoryAttribution('p',{receipts:[{receipt_id:'old-read',delivery_state:'supplied',
    historical_only:true,reference:{memory_id:'original',revision:2}}]},{stale:true});
  assert.match(html,/调用已被取代/);
  assert.match(html,/已供给（历史调用）/);
  assert.match(html,/original v2/);
});
