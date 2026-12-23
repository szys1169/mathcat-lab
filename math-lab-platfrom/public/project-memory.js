import {escapeHtml as h} from './research-v2-state.js';

const kinds={working:'工作记录',experiment:'实验记录',experience:'研究经验',conclusion:'历史结论',material:'外部材料'};
const states={active:'当前',superseded:'已替代',withdrawn:'已撤回',stale:'已过时',needs_recheck:'待复核'};
const assurance=value=>({unreviewed:'未验证',summary_only:'经验摘要',model_reviewed:'模型独立审核',computationally_verified:'计算验证',formally_verified:'形式验证'}[typeof value==='string'?value:value?.level]||'审核状态未说明');
const options=(labels,selected)=>'<option value="">全部</option>'+Object.entries(labels).map(([value,label])=>'<option value="'+h(value)+'" '+(selected===value?'selected':'')+'>'+h(label)+'</option>').join('');

const reviewLabel=value=>({pending:'等待独立审核',accepted:'审核已接受',rejected:'审核已拒绝',inconclusive:'审核未能确定',not_required:'仅作经验提示'}[value]||'尚未审核');
const hostLabel=value=>({eligible:'宿主检查可用，数学适用性仍须审核',blocked:'来源或读取条件尚不完整',stale:'依据已变化，须重新核对',submitted:'已提交检查'}[value]||'检查状态未知');
function experimentHtml(body){
  if(!body?.text)return '';
  let record;try{record=JSON.parse(body.text);}catch{return '<p>此片段不含完整实验字段，请继续读取原文核对输入、参数和验证状态。</p>';}
  const input=record.submission||record;
  const labels={parameters:'参数',seeds:'随机种子',environment:'环境',command:'命令',exit_code:'退出状态',started_at:'开始时间',ended_at:'结束时间'};
  return '<section><h4>实验数据</h4><p>文件存在不证明程序已经执行；有限结果不构成一般性证明。</p><dl>'+Object.entries(labels).map(([key,label])=>{
    const v=input[key];const unknown=!v||v.value===null||v.value===undefined;
    const value=unknown?'未知（'+(v?.unknown_reason||'未记录此字段')+'）':JSON.stringify(v.value);
    const provenance={host_observed:'宿主观察',model_reported:'模型自报',user_supplied:'用户提供',unknown:'未知来源'}[v?.provenance]||'未知来源';
    return '<dt>'+h(label)+'</dt><dd>'+h(value)+' · '+h(provenance)+'</dd>';
  }).join('')+'</dl></section>';
}
const changes={annotate:'添加目录注释',revise_content:'修订正文内容',withdraw:'撤回来源',mark_stale:'标记过时',pin:'指定给任务',unpin:'取消任务指定'};
const usesText=type=>['annotate','revise_content'].includes(type);
const usesTask=type=>['pin','unpin'].includes(type);
function taskChoices(panel,type){
  const tasks=panel.project.tasks||[];
  if(type==='pin')return tasks.filter(t=>!['completed','cancelled','superseded'].includes(t.state||t.status));
  const bound=(panel.uses?.pins||[]).map(p=>p.task_id);
  return bound.map(id=>tasks.find(t=>t.id===id)||{id,objective:'已有绑定任务 '+id});
}
function changeHtml(panel){
  if(!panel.selected)return '';
  if(panel.selected.revision!==panel.versions.at(-1)?.revision&&!panel.pendingChange)return '<p>正在查看历史版本；变更前请打开最新版本。</p>';
  const draft=panel.draft;
  const explanations={annotate:'目录注释不会改写原始结论。',revise_content:'修订生成未验证的新版本，须重新审核；旧正文和审核保留。',withdraw:'撤回后，依赖它的复用将重新核对，历史内容保留。',mark_stale:'标记来源过时，依赖它的复用须重新核对。',pin:'指定不会改变资料的审核等级或撤回状态。',unpin:'仅解除该任务的指定绑定。'};
  return '<section class="pmem-change" data-wb-stable="memory-form-'+h(panel.selected.memory_id)+'-'+h(panel.formEpoch[panel.selected.memory_id]||0)+'"><h4>管理此记忆</h4><label data-wb-stable="memory-operation">操作<select data-pmem-edit="type">'+Object.entries(changes).map(([type,title])=>'<option value="'+h(type)+'" '+(draft.type===type?'selected':'')+'>'+h(title)+'</option>').join('')+'</select></label><p>'+h(explanations[draft.type]||'请选择操作。')+'</p>'+
    (usesText(draft.type)?'<label data-wb-stable="memory-text">'+h(draft.type==='annotate'?'注释':'完整修订内容')+'<textarea data-pmem-edit="text" rows="5">'+h(draft.text)+'</textarea></label>':'')+
    (usesTask(draft.type)?'<label data-wb-stable="memory-task">任务<select data-pmem-edit="task_id"><option value="">选择任务</option>'+taskChoices(panel,draft.type).map(t=>'<option value="'+h(t.id)+'" '+(draft.task_id===t.id?'selected':'')+'>'+h(t.objective||t.focus||t.id)+'</option>').join('')+'</select></label>':'')+
    '<label data-wb-stable="memory-reason">变更原因<textarea data-pmem-edit="reason" rows="3">'+h(draft.reason)+'</textarea></label><button type="button" data-pmem-action="save-change" '+(panel.saving?'disabled':'')+'>'+h(panel.pendingChange?'重试上次变更':'保存变更')+'</button></section>';
}
function detailHtml(panel){
  const v=panel.selected;if(!v)return '';
  return '<section class="pmem-detail" data-wb-stable="memory-detail-'+h(v.memory_id)+'-'+h(v.revision)+'"><h4>'+h(v.title||v.memory_id)+' · v'+h(v.revision)+'</h4><p>'+h(states[v.lifecycle]||'未知状态')+' · '+h(assurance(v.assurance))+'</p>'+
    '<h4>原文</h4>'+(panel.body?'<p>字符 '+h(panel.body.offset)+'—'+h(panel.body.offset+panel.body.length)+' / '+h(panel.body.total_length)+' · SHA-256 '+h(panel.body.body_hash)+'</p><pre class="pmem-body">'+h(panel.body.text)+'</pre>'+(panel.body.next_offset!==null?'<button type="button" data-pmem-action="more-body">继续读原文</button>':'<p>当前原文已显示至结尾。</p>'):'<p>准确正文尚不可用；仍可获取的来源可在打开时核对。</p><button type="button" data-pmem-action="open-body">打开原文</button>')+
    (v.kind==='experiment'?experimentHtml(panel.body):'')+
    '<h4>目录注释</h4>'+((v.annotations||[]).map(a=>'<article><p>'+h(a.text||'')+'</p><small>'+h(a.reason||'')+'</small></article>').join('')||'<p>暂无目录注释。</p>')+
    '<h4>版本历史</h4>'+panel.versions.map(old=>'<button type="button" data-pmem-action="version" data-revision="'+h(old.revision)+'">v'+h(old.revision)+' · '+h(states[old.lifecycle]||'未知状态')+'</button>').join(' ')+
    '<h4>来源</h4>'+((v.source_refs||[]).length?(v.source_refs||[]).map(r=>'<p>'+h(r.collection)+' / '+h(r.source_id)+' · 源版本 '+h(r.source_revision??'未知')+'<br>来源指纹 '+h(r.content_hash||'未知')+(r.unavailable_reason?'<br>引用缺失：'+h(r.unavailable_reason):'')+'</p>').join(''):'<p>引用缺失：无法据此核对原始来源。</p>')+
    '<h4>引用任务与复用检查</h4>'+((panel.uses?.reuses||[]).map(r=>'<p>任务 '+h(r.task_id||'未绑定')+' · '+h(hostLabel(r.host_status))+' · '+h(reviewLabel(r.review_status))+'</p>').join('')||'<p>尚无显式复用记录。</p>')+
    (panel.uses?.pins||[]).map(p=>'<p>指定任务 '+h(p.task_id)+' · '+h(p.status==='active'?'绑定当前':'绑定已失效，须核对')+'</p>').join('')+changeHtml(panel)+'</section>';
}

/** Public panel controller; transport is the existing authenticated whiteboard client. */
export class ProjectMemoryPanel {
  constructor({api,project,onChange=()=>{},storage=globalThis.localStorage}){
    Object.assign(this,{api,project,onChange,storage});this.drafts={};this.formEpoch={};this.pendingChange=null;try{const saved=JSON.parse(storage?.getItem('mathcat.project-memory.drafts.'+project.id)||'{}');this.drafts=saved.drafts||{};this.pendingChange=saved.pendingChange||null;}catch{}this.filter={kinds:[],states:[],tags:[],limit:20};this.page={items:[],catalog_revision:0,next_cursor:null};this.cursor=null;this.attempted=false;this.loading=false;this.error='';this.notice='';this.ticket=0;this.selected=null;this.versions=[];this.uses={reuses:[],pins:[]};this.body=null;this.selectionTicket=0;this.observedCatalog=project.memory_catalog_revision;
  }
  async load(cursor=null){
    const ticket=++this.ticket;this.attempted=true;this.loading=true;this.error='';this.notice='';this.onChange();
    try{const page=await this.api.memoryList(this.project,{...this.filter,cursor});if(ticket!==this.ticket)return false;this.page=page;this.cursor=cursor;return true;}
    catch(error){if(ticket===this.ticket){this.error=error.message;this.errorCode=error.code;}return false;}
    finally{if(ticket===this.ticket){this.loading=false;this.onChange();}}
  }
  async refresh(){
    const selected=this.selected?{memory_id:this.selected.memory_id,revision:this.selected.revision}:null,ticket=this.selectionTicket;
    if(!await this.load())return false;
    if(selected&&ticket===this.selectionTicket)return this.select(selected.memory_id,selected.revision);
    return true;
  }
  next(){return this.page.next_cursor?this.load(this.page.next_cursor):Promise.resolve(false);}
  setFilters(filter){this.filter={...this.filter,...filter};return this.load();}
  async select(memoryId,revision=null){
    const ticket=++this.selectionTicket;this.error='';this.notice='';this.onChange();
    try{
      const [history,uses]=await Promise.all([this.api.memoryHistory(this.project,memoryId),this.api.memoryUses(this.project,memoryId)]);
      if(ticket!==this.selectionTicket)return false;
      const selected=revision===null?history.versions.at(-1):history.versions.find(v=>v.revision===revision);
      if(!selected)throw new Error('所选版本已不可用，请刷新目录。');
      this.selected=selected;this.versions=history.versions;this.uses=uses;this.body=null;
      if(selected.body_ref){const body=await this.api.memoryRead(this.project,{memory_id:memoryId,revision:selected.revision});if(ticket===this.selectionTicket)this.body=body;}
      return true;
    }catch(error){if(ticket===this.selectionTicket)this.error=error.message;return false;}
    finally{if(ticket===this.selectionTicket)this.onChange();}
  }
  async openBody(){
    if(!this.selected)return false;this.error='';this.notice='';
    try{
      const ready=await this.api.memoryPrepare(this.project,{memory_id:this.selected.memory_id,revision:this.selected.revision},this.page.catalog_revision);
      await this.load();return await this.select(ready.reference.memory_id,ready.reference.revision);
    }catch(error){this.error=error.message;this.onChange();return false;}
  }
  async moreBody(){
    if(!this.selected||this.body?.next_offset==null)return false;
    const ticket=this.selectionTicket,reference={memory_id:this.selected.memory_id,revision:this.selected.revision};this.error='';this.notice='';
    try{const body=await this.api.memoryRead(this.project,reference,{offset:this.body.next_offset});if(ticket===this.selectionTicket)this.body=body;return true;}
    catch(error){if(ticket===this.selectionTicket)this.error=error.message;return false;}
    finally{if(ticket===this.selectionTicket)this.onChange();}
  }
  async handleClick(button,root){
    switch(button.dataset.pmemAction){
      case 'filter':return this.setFilters({kinds:root.querySelector('[data-pmem-kind]').value?[root.querySelector('[data-pmem-kind]').value]:[],states:root.querySelector('[data-pmem-state]').value?[root.querySelector('[data-pmem-state]').value]:[],tags:root.querySelector('[data-pmem-tags]').value.split('\n').filter(Boolean)});
      case 'first':return this.refresh();
      case 'next':return this.next();
      case 'select':return this.select(button.dataset.memoryId);
      case 'version':return this.selected?this.select(this.selected.memory_id,Number(button.dataset.revision)):false;
      case 'open-body':return this.openBody();
      case 'more-body':return this.moreBody();
      case 'save-change':return this.saveChange();
      default:return false;
    }
  }
  get draft(){return this.drafts[this.selected?.memory_id]||{type:'annotate',text:'',reason:''};}
  keepDrafts(){try{this.storage?.setItem('mathcat.project-memory.drafts.'+this.project.id,JSON.stringify({drafts:this.drafts,pendingChange:this.pendingChange}));}catch{}}
  edit(patch){if(!this.selected)return false;this.notice='';this.drafts[this.selected.memory_id]={...this.draft,...patch};this.keepDrafts();this.onChange();return true;}
  saveChange(){
    if(this.saving)return this.saving;if(!this.selected)return Promise.resolve(false);
    this.notice='';const draft={...this.draft},memoryId=this.selected.memory_id;
    if(this.pendingChange&&this.pendingChange.reference.memory_id!==memoryId){this.error='另一项变更结果待确认，请先选择其记忆重试。';this.onChange();return Promise.resolve(false);}
    if(!this.pendingChange){
      if(!draft.reason.trim()||(usesText(draft.type)&&!draft.text.trim())){this.error='请填写变更原因和必要的内容。';this.onChange();return Promise.resolve(false);}
      if(!Object.hasOwn(changes,draft.type)){this.error='请选择有效操作。';this.onChange();return Promise.resolve(false);}
      if(this.selected.revision!==this.versions.at(-1)?.revision){this.error='请先打开最新版本再变更。';this.onChange();return Promise.resolve(false);}
      if(usesTask(draft.type)&&!taskChoices(this,draft.type).some(t=>t.id===draft.task_id)){this.error='请选择本项目当前允许的任务。';this.onChange();return Promise.resolve(false);}
      if(draft.type==='pin'&&this.selected.lifecycle!=='active'){this.error='无效来源不能通过指定恢复有效性。';this.onChange();return Promise.resolve(false);}
      const change={type:draft.type,...(usesText(draft.type)?{text:draft.text}:{}),...(usesTask(draft.type)?{task_id:draft.task_id}:{})};
      this.pendingChange={reference:{memory_id:memoryId,revision:this.selected.revision},expected_catalog_revision:this.page.catalog_revision,reason:draft.reason,change};this.keepDrafts();
    }
    const pending=this.pendingChange;this.error='';
    this.saving=(async()=>{
      try{
        await this.api.memoryChange(this.project,pending);this.pendingChange=null;
        const unchanged=this.draft.type===pending.change.type&&this.draft.reason===pending.reason&&(!usesText(pending.change.type)||this.draft.text===pending.change.text)&&(!usesTask(pending.change.type)||this.draft.task_id===pending.change.task_id);
        if(unchanged){this.drafts[memoryId]={type:pending.change.type,text:'',reason:'',task_id:this.draft.task_id||''};this.formEpoch[memoryId]=(this.formEpoch[memoryId]||0)+1;}
        this.keepDrafts();const refreshed=await this.load();if(refreshed)await this.select(memoryId);
        this.notice=refreshed?(unchanged?'变更已保存。':'上次变更已确认；新的草稿仍保留。'):'变更已保存；目录刷新失败，请手动刷新核对。';return true;
      }catch(error){
        if(error.status>=400&&error.status<500&&error.status!==408)this.pendingChange=null;
        this.keepDrafts();if(error.status===409){await this.load();await this.select(memoryId);this.error='目录或版本已更新，草稿已保留，请核对后重新提交。';}
        else this.error=error.message+'；草稿已保留。';return false;
      }finally{this.saving=null;this.onChange();}
    })();this.onChange();return this.saving;
  }
  html(){
    return '<section class="wb-card project-memory-panel"><h3>项目记忆</h3><p class="wb-muted">当前仅表示记录尚未撤回；数学正确性和适用条件须分别核对。浏览页面不计为 agent 阅读。</p>'+
      '<div class="pmem-filters"><label>类型<select data-pmem-kind>'+options(kinds,this.filter.kinds[0])+'</select></label><label>状态<select data-pmem-state>'+options(states,this.filter.states[0])+'</select></label><label>精确标签（每行一个）<textarea data-pmem-tags rows="2">'+h(this.filter.tags.join('\n'))+'</textarea></label><button type="button" data-pmem-action="filter">筛选</button><button type="button" data-pmem-action="first">从第一页刷新</button></div>'+
      (this.loading?'<p role="status">正在读取目录…</p>':'')+(this.error?'<p role="alert">'+h(this.error)+'</p>':'')+
      (this.notice?'<p role="status">'+h(this.notice)+'</p>':'')+'<div class="pmem-catalog">'+(this.page.items.length?this.page.items.map(v=>'<article class="wb-entry"><button type="button" data-pmem-action="select" data-memory-id="'+h(v.memory_id)+'">'+h(v.title||v.memory_id)+'</button><p>'+h(kinds[v.kind]||'未知类型')+' · '+h(states[v.lifecycle]||'未知状态')+' · v'+h(v.revision)+' · '+h(assurance(v.assurance))+'</p></article>').join(''):'<p>此页没有符合条件的记忆。</p>')+'</div>'+
      '<p>目录版本 '+h(this.page.catalog_revision)+' <button type="button" data-pmem-action="next" '+(!this.page.next_cursor||this.loading?'disabled':'')+'>下一页</button></p>'+detailHtml(this)+'</section>';
  }
}
