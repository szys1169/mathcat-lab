import test from 'node:test';
import assert from 'node:assert/strict';
import {ClassicResearchClient} from '../public/research-v2-classic.js';
import {escapeHtml} from '../public/research-v2-state.js';
import {timelineItems} from '../public/whiteboard-lab.js';
import {recordsHtml} from '../public/whiteboard-render.js';

test('activity displays completed summaries and tool fields while timeline hides both', () => {
  const events = [
    {seq:1, type:'run.started', payload:{}},
    {seq:2, type:'reasoning.delta', payload:{text:'incremental sentinel'}},
    {seq:3, type:'reasoning.completed', payload:{text:'completed summary ' + '界'.repeat(1200)}},
    {seq:4, type:'tool.completed', payload:{tool:'web_search', query:'finite sums', raw_jsonl:'private sentinel'}},
  ];
  const project = {id:'p', events, runs:[], usage:[], sessions:[], tasks:[], interactions:[]};
  const html = recordsHtml(project, escapeHtml);
  assert.match(html, /completed summary/);
  assert.match(html, /已截断/);
  assert.match(html, /finite sums/);
  assert.doesNotMatch(html, /incremental sentinel|private sentinel/);
  assert.deepEqual(timelineItems(project).map(row => row.id), ['event:1']);
});

test('classic refresh continues past a full page of reasoning, deduplicating stored activities', async () => {
  const all = [{seq:1,event_id:'opening',type:'run.started'}];
  const afterValues = [];
  const client = new ClassicResearchClient({
    storage:null,
    fetchImpl:async path => {
      if (path.endsWith('/snapshot')) return Response.json({project:{id:'p',event_cursor:all.at(-1).seq}});
      const after = Number(new URL(path, 'http://localhost').searchParams.get('after'));
      afterValues.push(after);
      const page = all.filter(event => event.seq > after).slice(0, 1000);
      const replay = after > 0 ? all.find(event => event.seq === after) : null;
      return Response.json({events:replay ? [replay, ...page] : page,event_cursor:page.at(-1)?.seq ?? after});
    },
  });
  const conversation = {id:'conv',researchProjectId:'p'};
  await client.load(conversation);
  for (let seq = 2; seq <= 1202; seq++) all.push({seq,type:'reasoning.delta'});
  all.push({seq:1203,event_id:'finished',type:'reasoning.completed',payload:{text:'Final summary.'}});
  const result = await client.load(conversation);
  assert.deepEqual(afterValues, [0,1,1001]);
  assert.deepEqual(result.board.events.map(event => event.event_id), ['opening','finished']);
  assert.deepEqual(result.activity.details, ['Final summary.']);
});

test('resuming the event window keeps an older Memory version selected across a catalog refresh',async ()=>{
  const {ProjectMemoryPanel} = await import('../public/project-memory.js');
  const {WhiteboardClient} = await import('../public/whiteboard-client.js');
  const versions = [1,2].map(revision=>({memory_id:'m',revision,title:'Lemma v'+revision,
    kind:'material',lifecycle:revision===1?'superseded':'active',source_refs:[],body_ref:null}));
  let cursor=1;
  const client=new ClassicResearchClient({storage:null,fetchImpl:async path=>{
    const url=new URL(path,'http://localhost');
    if (url.pathname.endsWith('/snapshot')) return Response.json({project:{id:'p',event_cursor:cursor}});
    if (url.pathname.endsWith('/memory')) return Response.json({items:[versions.at(-1)],catalog_revision:cursor});
    if (url.pathname.endsWith('/versions')) return Response.json({versions});
    if (url.pathname.endsWith('/uses')) return Response.json({pins:[],reuses:[]});
    const after=Number(url.searchParams.get('after'));
    const events=Array.from({length:Math.min(cursor-after,1000)},(_,i)=>({seq:after+i+1,
      type:after+i+1===cursor?'memory.changed':'reasoning.delta',event_id:'e'+(after+i+1)}));
    return Response.json({events,event_cursor:after+events.length});
  }});
  const conversation={id:'c',researchProjectId:'p'};
  const {board}=await client.load(conversation);
  const panel=new ProjectMemoryPanel({api:new WhiteboardClient(client,{storage:null}),project:board,storage:null});
  await panel.load();
  assert.ok(await panel.select('m',1));
  cursor=1203;
  panel.project=(await client.load(conversation)).board;
  assert.ok(await panel.refresh());
  assert.equal(panel.selected.revision,1);
  assert.deepEqual(panel.project.events.map(item=>item.seq),[1,1203]);
});
