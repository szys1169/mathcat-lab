import test from 'node:test';
import assert from 'node:assert/strict';
import {ProjectMemoryPanel} from '../public/project-memory.js';
import {ClassicResearchClient} from '../public/research-v2-classic.js';
import {WhiteboardClient} from '../public/whiteboard-client.js';
const response=value=>new Response(JSON.stringify({contract:'mathcat-research/v2',...value}),{headers:{'content-type':'application/json'}});
const project={id:'p',tasks:[]};

test('memory panel renders five kinds and lifecycles safely and pages through authenticated client',async()=>{
  const kinds=['working','experiment','experience','conclusion','material'];const states=['active','superseded','withdrawn','stale','needs_recheck'];
  const items=kinds.map((kind,i)=>({memory_id:'m'+i,revision:1,kind,lifecycle:states[i],title:i?'Source '+i:'<script>alert(1)</script>',assurance:'unreviewed',source_refs:[],private_execution:'PRIVATE SENTINEL'}));
  const calls=[];
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    calls.push({url:new URL(path,'http://localhost'),options});return response({items:calls.at(-1).url.searchParams.has('cursor')?[]:items,catalog_revision:7,next_cursor:calls.at(-1).url.searchParams.has('cursor')?null:'next-page'});
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project});
  await panel.load();const html=panel.html();
  for(const label of ['工作记录','实验记录','研究经验','历史结论','外部材料','当前','已替代','已撤回','已过时','待复核'])assert.ok(html.includes(label),label);
  assert.ok(html.includes('&lt;script&gt;alert(1)&lt;/script&gt;'));assert.ok(!html.includes('<script>'));assert.ok(!html.includes('PRIVATE SENTINEL'));
  await panel.next();assert.equal(calls.at(-1).url.searchParams.get('cursor'),'next-page');
  await panel.setFilters({kinds:['material'],states:['active'],tags:['exact tag']});
  const query=calls.at(-1).url.searchParams;assert.equal(query.get('kinds'),'material');assert.equal(query.get('states'),'active');assert.equal(query.get('tags'),'["exact tag"]');assert.equal(query.has('cursor'),false);
  assert.equal(calls.every(c=>c.options.method==='GET'),true);
});

test('memory detail shows exact ranges, versions, sources, reuse review and unknown experiment fields',async()=>{
  const calls=[];const reference={memory_id:'experiment',revision:2};
  const item={...reference,title:'Experiment source',annotations:[{text:'补充适用条件 <b>USER NOTE</b>',reason:'明确范围'}],kind:'experiment',lifecycle:'active',assurance:'unreviewed',body_ref:{kind:'artifact'},source_refs:[{project_id:'p',collection:'memory_experiments',source_id:'exp',source_revision:1,content_hash:'source-hash',unavailable_reason:null}]};
  const unknown={value:null,provenance:'unknown',unknown_reason:'种子未记录',evidence_refs:[]};
  const text=JSON.stringify({submission:{seeds:unknown,parameters:{value:{n:8},provenance:'model_reported',evidence_refs:[],unknown_reason:null}},note:'<script>attack()</script>'});
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    const url=new URL(path,'http://localhost');calls.push({url,options});
    if(url.pathname.endsWith('/memory'))return response({items:[item],catalog_revision:4,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:[{...item,revision:1,lifecycle:'superseded'},item]});
    if(url.pathname.endsWith('/uses'))return response({reuses:[{reuse_id:'r',task_id:'task',host_status:'eligible',review_status:'pending'}],pins:[]});
    if(url.pathname.endsWith('/read'))return response({reference,body_hash:'body-hash',offset:0,length:[...text].length,total_length:[...text].length,next_offset:null,text,lifecycle:'active',source_refs:item.source_refs});
    throw new Error('unexpected path '+path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project});await panel.load();await panel.select('experiment');const html=panel.html();
  for(const expected of ['原文','版本历史','source-hash','body-hash','task','等待独立审核','模型自报','未知','种子未记录','目录注释','补充适用条件'])assert.ok(html.includes(expected),expected);
  assert.ok(html.includes('&lt;script&gt;attack()&lt;/script&gt;'));assert.ok(!html.includes('<script>'));assert.ok(!html.includes('<b>USER NOTE</b>'));
  assert.equal(calls.every(c=>c.options.method==='GET'),true);
  assert.equal(calls.find(c=>c.url.pathname.endsWith('/read')).url.searchParams.get('revision'),'2');
});

test('opening an unfrozen body follows returned version and continues by Unicode offset',async()=>{
  let prepared=false;const calls=[];const original={memory_id:'material',revision:1,title:'Long material',kind:'material',lifecycle:'active',assurance:'unreviewed',body_ref:null,source_refs:[]};
  const current=()=>({...original,revision:prepared?2:1,body_ref:prepared?{kind:'artifact'}:null});
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    const url=new URL(path,'http://localhost');calls.push({url,options});
    if(url.pathname.endsWith('/memory'))return response({items:[current()],catalog_revision:prepared?8:7,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:prepared?[{...original,lifecycle:'superseded'},current()]:[original]});
    if(url.pathname.endsWith('/uses'))return response({reuses:[],pins:[]});
    if(url.pathname.endsWith('/prepare')){prepared=true;return response({reference:{memory_id:'material',revision:2}});}
    if(url.pathname.endsWith('/read')){const offset=Number(url.searchParams.get('offset'));const text=offset?'乙丁':'甲'.repeat(11999)+'🙂';return response({reference:{memory_id:'material',revision:2},body_hash:'hash',offset,length:[...text].length,total_length:12002,next_offset:offset?null:12000,text});}
    throw new Error(path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project});await panel.load();await panel.select('material');
  assert.ok(panel.html().includes('打开原文'));await panel.openBody();
  const post=calls.find(c=>c.options.method==='POST');assert.deepEqual(JSON.parse(post.options.body),{revision:1,expected_catalog_revision:7});assert.ok(post.options.headers['Idempotency-Key']);
  assert.ok(panel.html().includes('12000 / 12002'));await panel.moreBody();assert.ok(panel.html().includes('乙丁'));
  assert.equal(calls.at(-1).url.searchParams.get('offset'),'12000');assert.equal(calls.at(-1).url.searchParams.get('revision'),'2');assert.equal(calls.filter(c=>c.options.method==='POST').length,1);
});

test('memory changes preserve draft on conflict, coalesce double click and refresh withdrawal',async()=>{
  let catalog=3,lifecycle='active',conflict=true;const writes=[];
  const item=()=>({memory_id:'m',revision:1,title:'Source',kind:'material',lifecycle,assurance:'unreviewed',body_ref:null,source_refs:[]});
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    const url=new URL(path,'http://localhost');
    if(url.pathname.endsWith('/changes')){
      writes.push({body:JSON.parse(options.body),key:options.headers['Idempotency-Key']});
      if(conflict){conflict=false;catalog=4;return new Response(JSON.stringify({error:{code:'MEMORY_CATALOG_CONFLICT',message:'目录已更新'}}),{status:409});}
      await new Promise(resolve=>setTimeout(resolve,10));catalog++;if(writes.at(-1).body.change.type==='withdraw')lifecycle='withdrawn';return response({catalog_changed:true,affected_memory_ids:['m'],affected_reuse_ids:[]});
    }
    if(url.pathname.endsWith('/memory'))return response({items:[item()],catalog_revision:catalog,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:[item()]});
    if(url.pathname.endsWith('/uses'))return response({reuses:[],pins:[]});throw new Error(path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project,storage:null});await panel.load();await panel.select('m');
  panel.edit({type:'annotate',text:'保留我的 <script>draft()</script>',reason:'补充注释'});
  assert.equal(await panel.saveChange(),false);assert.ok(panel.html().includes('保留我的 &lt;script&gt;draft()&lt;/script&gt;'));assert.ok(panel.html().includes('草稿已保留'));
  const one=panel.saveChange(),two=panel.saveChange();await Promise.all([one,two]);assert.equal(writes.length,2);assert.equal(writes[1].body.expected_catalog_revision,4);assert.equal(writes[1].body.change.type,'annotate');assert.notEqual(writes[0].key,writes[1].key);
  panel.edit({type:'withdraw',reason:'此材料已撤回'});assert.equal(await panel.saveChange(),true);assert.ok(panel.html().includes('已撤回'));assert.equal(writes.length,3);assert.ok(!panel.html().includes('<script>'));
});

test('retrying an accepted change after response loss keeps subsequently edited draft',async()=>{
  let catalog=1,first=true;const writes=[];const item={memory_id:'m',revision:1,title:'Source',kind:'material',lifecycle:'active',assurance:'unreviewed',body_ref:null,source_refs:[]};
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    const url=new URL(path,'http://localhost');
    if(url.pathname.endsWith('/changes')){writes.push({body:JSON.parse(options.body),key:options.headers['Idempotency-Key']});if(first){first=false;catalog++;throw new Error('response lost after acceptance');}return response({catalog_changed:true});}
    if(url.pathname.endsWith('/memory'))return response({items:[item],catalog_revision:catalog,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:[item]});
    if(url.pathname.endsWith('/uses'))return response({reuses:[],pins:[]});throw new Error(path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project,storage:null});await panel.load();await panel.select('m');
  panel.edit({type:'annotate',text:'First submitted note',reason:'First reason'});assert.equal(await panel.saveChange(),false);
  panel.edit({text:'New unsaved note',reason:'New reason'});assert.equal(await panel.saveChange(),true);
  assert.equal(writes.length,2);assert.deepEqual(writes[0],writes[1]);assert.ok(panel.html().includes('New unsaved note'));assert.ok(panel.html().includes('New reason'));
});

test('content revisions remain unverified and task controls use existing active tasks',async()=>{
  const p={id:'p',tasks:[{id:'task',state:'running',objective:'Current target'},{id:'ended',state:'completed',objective:'Ended target'}]};
  let catalog=1,current={memory_id:'m',revision:1,title:'Original proposition',kind:'conclusion',lifecycle:'active',assurance:'model_reviewed',body_ref:null,source_refs:[]};
  const history=[],writes=[];let pins=[];
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path,options)=>{
    const url=new URL(path,'http://localhost');
    if(url.pathname.endsWith('/changes')){
      const body=JSON.parse(options.body);writes.push(body);catalog++;
      if(body.change.type==='revise_content'){history.push({...current,lifecycle:'superseded'});current={...current,revision:2,title:body.change.text,kind:'working',assurance:'unreviewed'};}
      if(body.change.type==='pin')pins=[{task_id:body.change.task_id,status:'active'}];
      if(body.change.type==='unpin')pins=[];
      if(body.change.type==='mark_stale')current={...current,lifecycle:'stale'};
      return response({catalog_changed:true});
    }
    if(url.pathname.endsWith('/memory'))return response({items:[current],catalog_revision:catalog,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:[...history,current]});
    if(url.pathname.endsWith('/uses'))return response({reuses:[],pins});throw new Error(path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project:p,storage:null});await panel.load();await panel.select('m');
  panel.edit({type:'revise_content',text:'Changed proposition',reason:'Fix assumptions'});assert.equal(await panel.saveChange(),true);assert.deepEqual(writes[0].change,{type:'revise_content',text:'Changed proposition'});assert.ok(panel.html().includes('未验证'));assert.ok(panel.html().includes('v1'));
  panel.edit({type:'pin',task_id:'task',reason:'Use in actual task'});assert.equal(await panel.saveChange(),true);assert.deepEqual(writes[1].change,{type:'pin',task_id:'task'});assert.ok(!panel.html().includes('Ended target'));
  panel.edit({type:'pin',task_id:'ended',reason:'Cannot use completed task'});assert.equal(await panel.saveChange(),false);assert.equal(writes.length,2);assert.ok(!panel.html().includes('变更已保存。'));
  panel.edit({type:'unpin',task_id:'task',reason:'Remove binding'});assert.equal(await panel.saveChange(),true);assert.deepEqual(writes[2].change,{type:'unpin',task_id:'task'});
  panel.edit({type:'mark_stale',reason:'Outdated'});assert.equal(await panel.saveChange(),true);assert.ok(panel.html().includes('已过时'));assert.equal(writes.length,4);
});

test('refresh updates an open detail after external withdrawal and keeps unsaved edits',async()=>{
  let withdrawn=false;
  const item=()=>({memory_id:'m',revision:1,title:'Current source',kind:'material',lifecycle:withdrawn?'withdrawn':'active',assurance:'unreviewed',body_ref:null,source_refs:[]});
  const classic=new ClassicResearchClient({storage:null,fetchImpl:async(path)=>{
    const url=new URL(path,'http://localhost');if(url.pathname.endsWith('/memory'))return response({items:[item()],catalog_revision:withdrawn?2:1,next_cursor:null});
    if(url.pathname.endsWith('/versions'))return response({versions:[item()]});if(url.pathname.endsWith('/uses'))return response({reuses:[],pins:[]});throw new Error(path);
  }});
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(classic,{storage:null}),project,storage:null});await panel.load();await panel.select('m');panel.edit({text:'Unsaved annotation',reason:'Keep this reason'});
  withdrawn=true;assert.equal(await panel.refresh(),true);assert.ok(panel.html().includes('已撤回 · 未验证'));assert.ok(panel.html().includes('Unsaved annotation'));assert.ok(panel.html().includes('Keep this reason'));
});
