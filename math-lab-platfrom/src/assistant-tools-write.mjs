import {V2_PREFIX,unwrapProject} from './research-v2-client.mjs';
import {assistantError} from './assistant-store.mjs';
import {pathId,projectPath,readKernel,tool} from './assistant-tools-read.mjs';

const text = {type:'string'};
const integer = {type:'integer'};

function requiredText(value,name,limit) {
  if (typeof value!=='string'||!value.trim()||value.length>limit) {
    throw assistantError('ASSISTANT_BAD_TOOL_INPUT',name+'须为非空文本且不超过 '+limit+' 字符。',400);
  }
  return value.trim();
}

const boundaryQuestions = tool('ask_research_boundaries',
  '确认研究边界时展示一组可点选的问题。每题首项为推荐选项，用户也可自行填写或跳过。提交后等待用户回答。',
  {settled:{type:'string',description:'截至本轮已经明确的条件，含前几轮仍有效的决定和本次变化。'},
    questions:{type:'array',minItems:1,maxItems:6,items:{
    type:'object',properties:{question:text,options:{type:'array',items:text,minItems:2,maxItems:5},reason:text},
    required:['question','options'],additionalProperties:false,
  }}},['questions'],({questions,settled})=>{
    const invalid = ()=>assistantError('ASSISTANT_BAD_TOOL_INPUT','请提供 1 至 6 个问题，每题 2 至 5 个不同的选项。',400);
    if (!Array.isArray(questions)||!questions.length||questions.length>6) throw invalid();
    return {status:'questions',settled:settled?requiredText(settled,'已确认内容',4000):'',questions:questions.map(row=>{
      if (!Array.isArray(row?.options)||row.options.length<2||row.options.length>5) throw invalid();
      const options = row.options.map(value=>requiredText(value,'选项',200));
      if (new Set(options).size!==options.length) throw invalid();
      return {question:requiredText(row.question,'问题',300),options,
        reason:row.reason?requiredText(row.reason,'推荐理由',300):''};
    })};
  });

function changed() {
  return assistantError('ASSISTANT_VERSION_CHANGED','研究或提问版本已变化，请保留草稿并重新确认。',409);
}

function runActive() {
  return assistantError('ASSISTANT_RUN_ACTIVE','项目已有运行，请先结束或在白板查看。',409);
}

function runVersions(snapshot) {
  return {problem_version:snapshot.problem_version,
    project_control_revision:snapshot.project_control?.revision,
    model_selection_revision:snapshot.model_selection?.revision};
}

export function createWriteActions({client,sessions,onProjectCreated,onRunStarted}) {
  async function snapshot(scope,options) {
    const project = unwrapProject(await readKernel(client,projectPath(scope,'/snapshot'),options));
    if (project.id!==scope.projectId) throw assistantError('ASSISTANT_SCOPE_DENIED','无权读取其它研究项目。',403);
    return project;
  }

  async function stage(scope,emit,fields) {
    const confirmation = await sessions.requestConfirmation(scope.id,scope.scopeId,fields);
    await emit('confirmation.requested',{confirmation});
    return {status:'awaiting_user',confirmation};
  }

  async function offerPlan(scope,emit,draft) {
    const problem = draft.problem+'\n\n研究方案\n'+draft.plan;
    return stage(scope,emit,{kind:'create_project',draftId:draft.id,workspaceId:scope.workspaceId,
      canStart:true,summary:draft.title+'\n'+problem,
      body:{title:draft.title,problem,workspace_id:scope.workspaceId}});
  }

  function tools(emit) {
    return [
      boundaryQuestions,
      tool('review_research_boundaries','仅在所有关键分支已有决定、没有待确认问题时，汇总各轮最终决定供用户复核，不生成方案。',
        {summary:{type:'string',description:'独立可读的最终边界，列出目标、适用范围、方法限制、验收条件及主动排除项。'}},
        ['summary'],({summary})=>({status:'review',summary:requiredText(summary,'边界摘要',8000)})),
      tool('draft_research_plan','生成完整研究方案并展示开始研究按钮，等待用户点击，勿再调用创建或启动工具。',{title:text,problem:text,plan:text},['title','problem','plan'],
        async (input,scope,{approvedSummary}={})=>{
          const plan = requiredText(input.plan,'研究方案',30_000);
          const draft = await sessions.saveDraft(scope.id,scope.scopeId,{
            title:requiredText(input.title,'标题',150),problem:requiredText(input.problem,'数学问题',30_000),
            plan:approvedSummary?'已确认的研究边界\n'+approvedSummary+'\n\n执行步骤\n'+plan:plan,
          });
          const {confirmation} = await offerPlan(scope,emit,draft);
          return {status:'draft',draft,confirmationId:confirmation.id};
        }),
      tool('create_project','请求用户确认按草稿创建一个项目。确认卡只负责创建。',{draft_id:text},['draft_id'],
        async (input,scope)=>{
          const session = sessions.read(scope.id,scope.scopeId);
          const draft = session.drafts.find(row=>row.id===input.draft_id);
          if (!draft) throw assistantError('ASSISTANT_DRAFT_MISSING','找不到当前项目范围内的草稿。',404);
          const existing = session.pendingConfirmations.find(card=>card.draftId===draft.id);
          if (existing) return {status:existing.state==='pending'?'awaiting_user':existing.state,confirmation:existing};
          return offerPlan(scope,emit,draft);
        }),
      tool('start_run','请求用户确认在当前项目按所示模式与时长启动。',{duration_seconds:integer,mode:{enum:['delegated','collaborative']}},
        ['duration_seconds','mode'],async (input,scope,options)=>{
          if (!Number.isSafeInteger(input.duration_seconds)||input.duration_seconds<1||input.duration_seconds>31_536_000
            || !['delegated','collaborative'].includes(input.mode)) {
            throw assistantError('ASSISTANT_BAD_TOOL_INPUT','请选择有效的运行时长和协作模式。',400);
          }
          const project = await snapshot(scope,options);
          if (project.runs?.some(run=>run.state!=='ended')) throw runActive();
          const summary = (project.title||project.id)+' · '+input.duration_seconds+' 秒 · '
            +(input.mode==='delegated'?'自动安排分工':'由我批准分工');
          return stage(scope,emit,{kind:'start_run',summary,body:{start_authorized:true,
            duration_seconds:input.duration_seconds,mode:input.mode,expected_versions:runVersions(project)}});
        }),
      tool('answer_human_question','起草指定猫猫提问的答复，交给用户确认。',{question_id:text,body:text},['question_id','body'],
        async (input,scope,options)=>{
          const questionId = pathId(input.question_id);
          const project = await snapshot(scope,options);
          const question = project.human_questions?.find(row=>row.id===questionId);
          const run = project.runs?.find(row=>row.id===question?.run_id);
          if (question?.state!=='open'||run?.state!=='waiting_human'||run.human_question_id!==questionId) throw changed();
          const body = requiredText(input.body,'答复',20_000);
          return stage(scope,emit,{kind:'answer_human_question',questionId,summary:body,
            body:{body,run_id:run.id,expected_revision:question.revision,
              expected_versions:{problem_version:project.problem_version,control_epoch:run.control_epoch}}});
        }),
    ];
  }

  async function startProject(scope,project,body,key) {
    const replay = project.runs?.some(run=>run.idempotency_key===key);
    if (!replay && project.runs?.some(run=>run.state!=='ended')) throw runActive();
    const current = runVersions(project);
    if (!replay && Object.entries(body.expected_versions).some(([field,value])=>current[field]!==value)) throw changed();
    const result = await client.request(projectPath(scope,'/runs'),{method:'POST',body,idempotencyKey:key});
    const run = result.run||result;
    await onRunStarted?.(project.id,run,scope,body);
    return {projectId:project.id,runId:run.id};
  }

  async function confirm(item,scope,start) {
    if (start!==undefined && (item.kind!=='create_project' || !item.canStart ||
        !['delegated','collaborative'].includes(start?.mode) ||
        !Number.isSafeInteger(start.duration_seconds) || start.duration_seconds<60 || start.duration_seconds>604800)) {
      throw assistantError('ASSISTANT_BAD_START','请选择分工方式和 1 分钟至 7 天的研究时长。',400);
    }
    if (item.projectId!==scope.projectId || item.scopeId!==scope.scopeId) throw changed();
    const key = 'assistant-'+(item.kind==='create_project'?'create-'+item.draftId:item.id);
    const write = path=>client.request(path,{method:'POST',body:item.body,idempotencyKey:key});
    if (item.kind==='create_project') {
      if (item.workspaceId!==scope.workspaceId || item.body.workspace_id!==scope.workspaceId) throw changed();
      const project = unwrapProject(await write(V2_PREFIX+'/projects'));
      const conversation = await onProjectCreated?.(project,scope,item.body.problem);
      const created = {projectId:project.id,conversationId:conversation?.id??null};
      if (!start) return created;
      const target = {...scope,...created};
      const fresh = await snapshot(target);
      if (fresh.problem_version!==1) throw changed();
      const run = await startProject(target,fresh,{
        start_authorized:true,mode:start.mode,duration_seconds:start.duration_seconds,
        expected_versions:runVersions(fresh),
      },key+'-run');
      return {...created,...run};
    }
    const project = await snapshot(scope);
    if (item.kind==='start_run') return startProject(scope,project,item.body,key);
    if (item.kind==='answer_human_question') {
      const replay = project.commands?.some(command=>command.idempotency_key===key);
      if (!replay) {
        const question = project.human_questions?.find(row=>row.id===item.questionId);
        const run = project.runs?.find(row=>row.id===item.body.run_id);
        if (question?.state!=='open'||question.run_id!==item.body.run_id||question.revision!==item.body.expected_revision
          ||run?.state!=='waiting_human'||run.human_question_id!==item.questionId
          ||run.control_epoch!==item.body.expected_versions.control_epoch
          ||project.problem_version!==item.body.expected_versions.problem_version) throw changed();
      }
      const result = await write(projectPath(scope,'/human-questions/'+pathId(item.questionId)+'/answer'));
      return {projectId:project.id,commandId:(result.command||result).id};
    }
    throw assistantError('ASSISTANT_ACTION_DENIED','此确认操作不可执行。',403);
  }
  return {tools,confirm};
}
