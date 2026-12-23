import {V2_PREFIX} from './research-v2-client.mjs';
import {assistantError} from './assistant-store.mjs';
import {withDeadline} from './assistant-deadline.mjs';
import fs from 'node:fs/promises';
import path from 'node:path';
import {constants} from 'node:fs';
import {resolveWorkspaceEntry} from './workspace-files.mjs';

export function pathId(id) {
  if (typeof id !== 'string' || !/^[a-z0-9_-]{1,200}$/i.test(id)) {
    throw assistantError('ASSISTANT_INVALID_ID','标识无效。',400);
  }
  return encodeURIComponent(id);
}

export function projectPath(scope,suffix='') {
  if (!scope.projectId) throw assistantError('ASSISTANT_PROJECT_REQUIRED','请先打开研究项目。',409);
  return V2_PREFIX+'/projects/'+pathId(scope.projectId)+suffix;
}

export function tool(name,description,properties,required,run) {
  return {name,description,parameters:{type:'object',properties,required,additionalProperties:false},
    async run(input,scope,options) {
      for (const key of Object.keys(input)) {
        if (['projectId','project_id','workspaceId','workspace_id'].includes(key)) {
          throw assistantError('ASSISTANT_SCOPE_DENIED','科研助手工具使用当前会话绑定的工作区与项目。',403);
        }
        if (!Object.hasOwn(properties,key)) throw assistantError('ASSISTANT_BAD_TOOL_INPUT','工具参数无效。',400);
      }
      for (const key of required) {
        if (input[key]==null) throw assistantError('ASSISTANT_BAD_TOOL_INPUT','缺少工具参数 '+key+'。',400);
      }
      return run(input,scope,options);
    },
  };
}

const pick = (value,fields)=>Object.fromEntries(fields.filter(field=>value && Object.hasOwn(value,field)).map(field=>[field,value[field]]));
const rows = value=>Array.isArray(value)?value:[];
const source = (kind,id,href,label)=>({kind,id,href,label});
const string = {type:'string'};
const integer = {type:'integer'};
const TEXT_EXTENSIONS = new Set(['.txt','.md','.tex','.bib','.sty','.lean','.csv','.tsv','.json','.yaml','.yml']);

function safeWorkspacePath(relative) {
  return relative.split(/[\\/]/).every(part=>{
    const name = part.toLowerCase();
    return name && name!=='.' && name!=='..' && !name.startsWith('.env')
      && !['.git','.codex','.agents','.mathcat','.platform','.ssh','runtime','runtime-data','node_modules','target'].includes(name)
      && !/^(?:.*[-_.])?(?:token|credentials|secret)(?:[-_.].*)?$/.test(name);
  });
}

async function workspaceState(input,scope) {
  const workspace = scope.workspace;
  if (!workspace?.path) throw assistantError('ASSISTANT_WORKSPACE_MISSING','请先选择工作区。',404);
  const requested = input.path ?? '';
  if (typeof requested!=='string' || requested && (!safeWorkspacePath(requested)||path.isAbsolute(requested)||/[:\x00-\x1f]/.test(requested))) {
    throw assistantError('ASSISTANT_PATH_DENIED','此路径不属于可读取的工作区文件。',403);
  }
  const entry = await resolveWorkspaceEntry(workspace,requested||'.');
  const realRelative = path.relative(entry.realRoot,entry.realFile);
  if (realRelative && !safeWorkspacePath(realRelative)) {
    throw assistantError('ASSISTANT_PATH_DENIED','此路径指向受保护的文件。',403);
  }
  if (entry.stat.isDirectory()) {
    const children = (await fs.readdir(entry.realFile,{withFileTypes:true})).filter(child=>
      safeWorkspacePath(child.name) && (child.isDirectory() || child.isFile()&&TEXT_EXTENSIONS.has(path.extname(child.name).toLowerCase())));
    return {workspaceId:workspace.id,path:requested||'.',entries:children.slice(0,50).map(child=>({
      name:child.name,directory:child.isDirectory(),
    })),truncated:children.length>50};
  }
  if (!TEXT_EXTENSIONS.has(path.extname(entry.realFile).toLowerCase())) {
    throw assistantError('ASSISTANT_PATH_DENIED','科研助手只读取工作区文本文件。',403);
  }
  const handle = await fs.open(entry.realFile,constants.O_RDONLY|(constants.O_NOFOLLOW||0));
  try {
    const stable = await handle.stat();
    if (!stable.isFile() || stable.size>2*1024*1024) {
      throw assistantError('ASSISTANT_FILE_LIMIT','文本文件超出 2 MiB 或不可读取。',422);
    }
    const buffer = Buffer.alloc(Math.min(stable.size,60_000)+1);
    const {bytesRead} = await handle.read(buffer);
    const rechecked = await resolveWorkspaceEntry(workspace,requested);
    if (rechecked.realFile!==entry.realFile || rechecked.stat.ino!==stable.ino || rechecked.stat.dev!==stable.dev) {
      throw assistantError('ASSISTANT_PATH_DENIED','工作区文件在读取时发生变化，请重试。',403);
    }
    const truncated = stable.size>bytesRead || bytesRead>60_000;
    const text = new TextDecoder('utf-8',{fatal:true}).decode(buffer.subarray(0,Math.min(bytesRead,60_000)),{stream:truncated});
    return {workspaceId:workspace.id,path:entry.relative,text,truncated};
  } finally {await handle.close();}
}
const SELECT = {
  runs:['id','state','mode','problem_version','control_epoch','stop_reason','started_at','ended_at'],
  sessions:['id','role','state','run_id','problem_version','task_id','current_invocation_id'],
  nodes:['id','node_type','title','body','revision','work_state','assurance','validity'],
  candidates:['id','title','claim','status','assurance','validity','proof_artifact_id','memory_reuse_ids'],
  reviews:['id','state','verdict','candidate_id','reviewer_session_id'],
  facts:['id','claim','validity','assurance','candidate_id','memory_dependency_refs','memory_reuse_ids'],
  usage:['id','run_id','session_id','state','model','input_tokens','output_tokens','reasoning_artifact_id'],
  invocation_records:['id','status','committed_at'],
  artifacts:['id','name','filename','media_type','sha256','size','assurance'],
};

function bounded(value) {
  let truncated = false;
  function trim(row) {
    if (typeof row==='string' && row.length>5000) {
      truncated = true;
      return row.slice(0,5000);
    }
    if (Array.isArray(row)) {
      truncated ||= row.length>25;
      return row.slice(0,25).map(trim);
    }
    if (row && typeof row==='object') return Object.fromEntries(Object.entries(row).map(([key,item])=>[key,trim(item)]));
    return row;
  }
  return {...trim(value),truncated:truncated||value.truncated===true};
}

function query(input) {
  const params = new URLSearchParams();
  for (const [key,value] of Object.entries(input)) if (value!==undefined) params.set(key,value);
  return params.size?'?'+params:'';
}

function exactInteger(value,min,max=Number.MAX_SAFE_INTEGER) {
  if (!Number.isSafeInteger(value)||value<min||value>max) {
    throw assistantError('ASSISTANT_BAD_TOOL_INPUT','版本、偏移和数量须在允许范围内。',400);
  }
  return value;
}

const memoryFields = ['memory_id','revision','kind','title','tags','created_at','supersedes_revision',
  'source_refs','lifecycle','assurance','origin_problem_version'];

function memoryGet(client,path,options) {
  return readKernel(client,path,options).catch(error=>{
    if (error.status===404 && !error.code) {
      throw assistantError('ASSISTANT_MEMORY_UNAVAILABLE','当前研究内核不支持此项目记忆读取接口。',404);
    }
    throw error;
  });
}

export async function readKernel(client,path,{signal, ...options} = {}) {
  return withDeadline(combined=>client.request(path,{...options,signal:combined}),{
    timeoutMs:client.timeoutMs || 15_000,signal,
    timeout:{code:'ASSISTANT_KERNEL_TIMEOUT',message:'研究服务读取超时，可重试。'},
    unavailable:{code:'ASSISTANT_KERNEL_UNAVAILABLE',message:'研究服务暂时无法读取，可重试。'}});
}

export function createReadTools({client}) {
  return [
    tool('read_workspace_state','列出当前工作区文件或读取一个允许的相对文本路径。',{path:string},[],workspaceState),
    tool('read_project_snapshot','读取当前研究项目的成果、审核、运行与调用概况。',{},[],async (_input,scope,options)=>{
      const path = projectPath(scope,'/snapshot');
      const response = await readKernel(client,path,options);
      const project = response.project || response;
      if (project.id!==scope.projectId) throw assistantError('ASSISTANT_SCOPE_DENIED','研究服务返回了其它项目。',403);
      const snapshot = pick(project,['id','title','problem','problem_version','revision','memory_catalog_revision','event_cursor','result_state','lifecycle']);
      for (const [key,fields] of Object.entries(SELECT)) snapshot[key] = rows(project[key]).map(row=>pick(row,fields));
      return bounded({project:snapshot,sources:[source('project',project.id,path,project.title)]});
    }),
    tool('list_projects','列出当前工作区的研究项目。',{cursor:string},[],async (input,scope,options)=>{
      const path = V2_PREFIX+'/projects'+query({workspace_id:scope.workspace.id,limit:25,cursor:input.cursor});
      const result = await readKernel(client,path,options);
      return bounded({projects:rows(result.projects).map(row=>pick(row,['id','title','lifecycle','problem_version','result_state'])),
        next_cursor:result.next_cursor});
    }),
    tool('read_events','按序号继续读取当前项目的公开事件。',{after:integer,limit:integer},[],async (input,scope,options)=>{
      const after = exactInteger(input.after??0,0);
      const limit = exactInteger(input.limit??25,1,25);
      const result = await readKernel(client,projectPath(scope,'/events'+query({format:'json',after})),options);
      const events = rows(result.events).slice(0,limit).map(event=>({...pick(event,['seq','type','occurred_at','research_revision']),
        payload:pick(event.payload,['run_id','session_id','invocation_id','item_id','text','source','summary','status','stale'])}));
      return bounded({events,event_cursor:rows(result.events).length>limit?events.at(-1).seq:result.event_cursor});
    }),
    tool('read_artifact','读取当前项目中已登记的文本产物。',{artifact_id:string},['artifact_id'],async (input,scope,options)=>{
      const path = projectPath(scope,'/artifacts/'+pathId(input.artifact_id)+'/content');
      const result = await readKernel(client,path,{...options,textLimit:24_000});
      return {...result,sources:[source('artifact',input.artifact_id,path,'研究产物 '+input.artifact_id)]};
    }),
    tool('read_statement','读取指定的精确数学陈述。',{statement_id:string},['statement_id'],async (input,scope,options)=>{
      const path = projectPath(scope,'/statements/'+pathId(input.statement_id));
      const result = await readKernel(client,path,options);
      return bounded({statement:result.statement,sources:[source('statement',input.statement_id,path)]});
    }),
    tool('search_evidence','在当前项目中查找材料与已记录的数学证据。',{query:string},['query'],async (input,scope,options)=>{
      if (typeof input.query!=='string'||!input.query.trim()||Buffer.byteLength(input.query)>4096) {
        throw assistantError('ASSISTANT_BAD_TOOL_INPUT','证据检索词须为非空文本且不超过 4096 字节。',400);
      }
      const result = await readKernel(client,projectPath(scope,'/evidence/search'+query({q:input.query})),options);
      return bounded({results:rows(result.results).map(row=>({kind:row.kind,record:pick(row.record,
        ['id','title','claim','text','summary','assurance','validity','source_refs','proof_artifact_id'])}))});
    }),
    tool('read_human_questions','读取当前项目等待人工答复的猫猫提问。',{run_id:string},[],async (input,scope,options)=>{
      const runId = input.run_id===undefined?undefined:pathId(input.run_id);
      const path = projectPath(scope,'/human-questions'+query({run_id:runId}));
      const result = await readKernel(client,path,options);
      return bounded({human_questions:rows(result.human_questions).map(row=>pick(row,
        ['id','run_id','revision','state','status','question','body','problem_version','created_at']))});
    }),
    tool('read_materials','列出当前项目登记的用户材料。',{},[],async (_input,scope,options)=>{
      const result = await readKernel(client,projectPath(scope,'/evidence'),options);
      const materials = rows(result.artifacts).filter(row=>row.source_type==='user_import')
        .map(row=>pick(row,[...SELECT.artifacts,'problem_version','material_role']));
      return bounded({materials});
    }),
    tool('read_reasoning_index','分页读取公开的研究调用推理索引。',{run_id:string,session_id:string,cursor:string,limit:integer},[],async (input,scope,options)=>{
      const path = projectPath(scope,'/reasoning'+query({run_id:input.run_id?pathId(input.run_id):undefined,
        session_id:input.session_id?pathId(input.session_id):undefined,cursor:input.cursor,limit:exactInteger(input.limit??25,1,25)}));
      return bounded(await readKernel(client,path,options));
    }),
    tool('read_reasoning_trace','读取指定调用的公开推理、工具轨迹与记忆归因，缺失时说明未知。',{invocation_id:string,after:integer},['invocation_id'],async (input,scope,options)=>{
      const path = projectPath(scope,'/reasoning/'+pathId(input.invocation_id)+query({
        include_events:true,include_memory_context:true,limit:25,after:exactInteger(input.after??0,0),
      }));
      const sources = [source('invocation',input.invocation_id,path,'调用 '+input.invocation_id)];
      try {return bounded({...await readKernel(client,path,options),sources});}
      catch(error) {
        if (error.code!=='REASONING_UNAVAILABLE') throw error;
        return bounded({unavailable:true,code:error.code,details:error.details,sources});
      }
    }),
    tool('list_project_memory','列出当前项目的记忆目录，目录可见不等于研究调用已读取。',
      {kinds:string,states:string,tags:{type:'array',items:string},limit:integer,cursor:string},[],async (input,scope,options)=>{
      const params = {...input};
      if (params.tags!==undefined) {
        if(!Array.isArray(params.tags)||params.tags.some(item=>typeof item!=='string')) {
          throw assistantError('ASSISTANT_BAD_TOOL_INPUT','标签必须是文本数组。',400);
        }
        params.tags = JSON.stringify(params.tags);
      }
      if (params.limit!==undefined) params.limit = exactInteger(params.limit,1,25);
      let resetPagination = false;
      let result;
      try {result = await memoryGet(client,projectPath(scope,'/memory'+query(params)),options);}
      catch(error) {
        if (error.code!=='MEMORY_CURSOR_STALE'||!params.cursor) throw error;
        delete params.cursor;
        result = await memoryGet(client,projectPath(scope,'/memory'+query(params)),options);
        resetPagination = true;
      }
      return {items:rows(result.items).map(row=>pick(row,memoryFields)),
        catalog_revision:result.catalog_revision,next_cursor:result.next_cursor,resetPagination};
    }),
    tool('read_memory_versions','读取同一项目记忆的历史版本与状态。',{memory_id:string},['memory_id'],async (input,scope,options)=>{
      const result = await memoryGet(client,projectPath(scope,'/memory/'+pathId(input.memory_id)+'/versions'),options);
      return bounded({versions:rows(result.versions).map(row=>pick(row,memoryFields))});
    }),
    tool('read_memory_body','读取指定版本和字符区间的原文，不能换用其它版本。',
      {memory_id:string,revision:integer,offset:integer,length:integer},['memory_id','revision','offset','length'],async (input,scope,options)=>{
      const revision = exactInteger(input.revision,1);
      const offset = exactInteger(input.offset,0);
      const length = exactInteger(input.length,1,12000);
      const path = projectPath(scope,'/memory/'+pathId(input.memory_id)+'/read'+query({revision,offset,length}));
      const body = await memoryGet(client,path,options);
      if (body.reference?.memory_id!==input.memory_id || body.reference.revision!==revision || body.offset!==offset) {
        throw assistantError('ASSISTANT_MEMORY_MISMATCH','研究服务未返回所请求的准确版本和区间。',502);
      }
      return {...pick(body,['reference','text','offset','length','total_length','next_offset','body_hash','source_refs','lifecycle']),
        truncated:body.offset>0 || body.next_offset!=null,
        sources:[source('memory',input.memory_id,path,'记忆 '+input.memory_id+' v'+revision)]};
    }),
    tool('read_memory_uses','读取指定记忆的显式复用与置顶记录。',{memory_id:string},['memory_id'],async (input,scope,options)=>{
      const result = await memoryGet(client,projectPath(scope,'/memory/'+pathId(input.memory_id)+'/uses'),options);
      return bounded({reuses:rows(result.reuses).map(row=>pick(row,['reuse_id','reference','memory_id','revision','read_receipt_ids',
        'host_status','review_status','candidate_id','review_id'])),
      pins:rows(result.pins).map(row=>pick(row,['id','reference','task_id','status']))});
    }),
  ];
}
