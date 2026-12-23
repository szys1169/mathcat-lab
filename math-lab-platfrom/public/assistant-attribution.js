import {escapeHtml as h,label} from './research-v2-state.js';

const rows = value=>Array.isArray(value)?value:[];
const permittedId = value=>typeof value==='string'&&/^[a-z0-9_-]{1,200}$/i.test(value);

export function renderMemoryAttribution(projectId,context,{stale=false}={}) {
  if (!permittedId(projectId)) return '';
  const status = stale===true ? '<p class="assistant-invocation-status">调用已被取代</p>' : '';
  if (!context) return status;
  const base = '/api/v2/research/projects/'+encodeURIComponent(projectId);
  const link = (path,text)=>'<a href="'+h(path)+'" target="_blank" rel="noopener noreferrer">'+h(text)+'</a>';
  const call = id=>permittedId(id)
    ? link(base+'/reasoning/'+encodeURIComponent(id)+'?include_events=true&include_memory_context=true','调用 '+id)
    : '调用未知';
  const memory = ref=>permittedId(ref?.memory_id)&&Number.isSafeInteger(ref.revision)&&ref.revision>0
    ? link(base+'/memory/'+encodeURIComponent(ref.memory_id)+'/read?revision='+ref.revision+'&offset=0&length=12000',
      ref.memory_id+' v'+ref.revision)
    : '版本未知';
  const list = (name,records,render)=>'<div><strong>'+h(name)+'</strong>'
    +(rows(records).length?'<ul>'+rows(records).map(row=>'<li>'+render(row)+'</li>').join('')+'</ul>'
      :'<p>'+h(name)+'未知</p>')+'</div>';
  const catalog = context.catalog;
  const requestState = {pending:'已请求',prepared:'待供给',supplied:'请求已供给',expired:'请求已过期',failed:'请求失败'};
  const receiptState = {supplied:'已供给',prepared:'已准备，供给待确认',unknown:'供给待确认',failed:'供给失败'};
  const reviewState = {pending:'审核待定',accepted:'审核接受',rejected:'审核拒绝',needs_recheck:'需要复核'};
  return '<section class="assistant-attribution" aria-label="记忆归因">'+status+'<p>'
    +(catalog?.visible===true?'目录可见':'目录可见性未知')
    +(rows(catalog?.references).length?' · '+catalog.references.map(memory).join('、'):'')+'</p>'
    +list('请求',context.requests,row=>h(requestState[row.state]||'请求状态未知')+' · '+h(row.request_id||'请求未知')
      +' · '+call(row.request_invocation_id)+' · '+memory(row.reference))
    +list('供给',context.receipts,row=>h(row.historical_only===true&&row.delivery_state==='supplied'
      ? '已供给（历史调用）' : receiptState[row.delivery_state]||'供给状态未知')+' · '+h(row.receipt_id||'回执未知')
      +' · '+call(row.supply_invocation_id||row.prepared_invocation_id)+' · '+memory(row.reference))
    +list('显式复用',context.reuses,row=>h(row.reuse_id||'复用编号未知')+' · '+memory(row.reference)
      +' · '+call(row.reuse_invocation_id)+' · '+h(reviewState[row.review_status]||'审核状态未知')
      +(row.host_status?' · '+h({eligible:'宿主检查通过',blocked:'宿主检查阻止'}[row.host_status]||row.host_status):''))
    +list('Fact 准入',context.facts,row=>(row.admitted===true?'Fact 已准入':'Fact 准入未知')
      +' · '+h(row.fact_id||'编号未知')+' · '+h(row.validity?label(row.validity):'有效性未知')
      +rows(row.sources).map(source=>' · '+h(source.reuse_id||'复用未知')+' '+memory(source.reference)).join(''))
    +(context.truncated?'<p>归因资料已截断。</p>':'')+'</section>';
}
