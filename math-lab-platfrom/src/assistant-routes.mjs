import {boundaryReply} from './assistant-boundaries.mjs';
import {assistantError} from './assistant-store.mjs';
import {AssistantStreams} from './assistant-sse.mjs';
import {createAssistantModel} from './assistant-llm.mjs';
import {runAssistantTurn} from './assistant-agent-loop.mjs';

const BASE = '/api/assistant';
const DEFAULT_PROMPT = '你是 MathCat 科研助手。请用可核对的资料解释研究。缺少依据时说明未知。';

function asError(error) {
  if (error.status >= 400 && error.status < 600) {
    return {status:error.status,code:error.code||'ASSISTANT_REQUEST_FAILED',message:error.message,
      retryable:error.status>=500};
  }
  const timeout = ['TimeoutError','AbortError'].includes(error.name);
  return {status:timeout?504:502,code:timeout?'ASSISTANT_TIMEOUT':'ASSISTANT_UNAVAILABLE',
    message:timeout?'模型请求超时，请重试。':'科研助手暂时无法完成请求，请重试。',retryable:true};
}

export function createAssistantRoutes({
  sessions,workspaceStore,config,model=createAssistantModel(config),streams=new AssistantStreams(),
  toolsFor=()=>[],systemPrompt=DEFAULT_PROMPT,confirmAction,initError,
}) {
  const bindings = new Map();
  const active = new Map();
  const configuration = {configured:!config.missing.length,missing:config.missing};

  function context(workspaceId,conversationId) {
    const workspace = workspaceStore.listWorkspaces().find(row=>row.id===workspaceId);
    if (!workspace) throw assistantError('ASSISTANT_WORKSPACE_MISSING','请先选择工作区。',404);
    const conversation = conversationId ? workspaceStore.getConversation(conversationId) : null;
    if (conversationId && (!conversation || conversation.workspaceId!==workspace.id)) {
      throw assistantError('ASSISTANT_CONVERSATION_MISSING','会话不属于当前工作区。',404);
    }
    return {workspace,conversationId:conversation?.id??null,projectId:conversation?.researchProjectId??null};
  }

  function current(id,scopeId) {
    const session = sessions.read(id,scopeId);
    const binding = bindings.get(id);
    const resolved = binding && context(session.workspaceId,binding.conversationId);
    if (!resolved || resolved.projectId!==session.projectId) {
      throw assistantError('ASSISTANT_SCOPE_CHANGED','研究项目已切换，请刷新科研助手。');
    }
    return {session,scope:{...resolved,id,scopeId,workspaceId:session.workspaceId}};
  }

  function sessionView({session,scope}) {
    const turn = active.get(session.id);
    return {session,configuration,turnActive:Boolean(turn),streamCursor:streams.cursor(scope,turn?.from)};
  }

  async function finishTurn(scope,turn,controller) {
    const {id,scopeId} = scope;
    const emit = (type,value)=>{
      current(id,scopeId);
      streams.publish(scope,type,{turnId:turn.id,...value});
    };
    try {
      const {session} = current(id,scopeId);
      emit('turn.started',{turn});
      const tools = await toolsFor(scope,{sessions,emit});
      const result = await runAssistantTurn({model,tools,config,system:systemPrompt,history:session.turns,
        scope,emit,signal:controller.signal});
      current(id,scopeId);
      const reply = await sessions.addTurn(id,scopeId,{role:'assistant',replyTo:turn.id,status:'completed',...result});
      emit('turn.completed',{turn:reply,contextDropped:reply.contextDropped??0});
    } catch(error) {
      if (error.code==='ASSISTANT_SCOPE_CHANGED' || controller.signal.aborted) return;
      const failure = asError(error);
      try {
        current(id,scopeId);
        const reply = await sessions.addTurn(id,scopeId,{role:'assistant',replyTo:turn.id,status:'failed',
          content:failure.message,error:failure});
        emit('turn.failed',{error:failure,turn:reply});
      } catch {}
    } finally {
      if (active.get(id)?.controller === controller) active.delete(id);
    }
  }

  async function route({req,res,url,pathname,sendJson,readBody}) {
    if (!pathname.startsWith(BASE+'/')) return false;
    const method = req.method;
    try {
      if (initError) throw assistantError('ASSISTANT_STORE_INVALID','科研助手会话存储无法读取。',503);
      if (method==='POST' && pathname===BASE+'/sessions') {
        const body = await readBody(req);
        const scope = context(body.workspaceId,body.conversationId);
        if (body.projectId!==undefined && body.projectId!==scope.projectId) {
          throw assistantError('ASSISTANT_SCOPE_DENIED','项目与当前会话不一致。',403);
        }
        const session = await sessions.bind(scope.workspace.id,scope.projectId);
        const old = bindings.get(session.id);
        if (old && old.scopeId!==session.scopeId) {
          active.get(session.id)?.controller.abort();
          active.delete(session.id);
          streams.close(old);
        }
        bindings.set(session.id,{...scope,id:session.id,scopeId:session.scopeId});
        sendJson(res,200,sessionView(current(session.id,session.scopeId)));
      } else if (method==='GET' && pathname===BASE+'/stream') {
        const {scope} = current(url.searchParams.get('sessionId'),url.searchParams.get('scopeId'));
        streams.attach(scope,res,{lastEventId:req.headers['last-event-id'] ?? url.searchParams.get('after') ?? undefined});
      } else if (method==='GET' && /^\/api\/assistant\/sessions\/[^/]+$/.test(pathname)) {
        const id = pathname.split('/').at(-1);
        sendJson(res,200,sessionView(current(id,url.searchParams.get('scopeId'))));
      } else if (method==='POST' && /^\/api\/assistant\/sessions\/[^/]+\/messages$/.test(pathname)) {
        const id = pathname.split('/').at(-2);
        const body = await readBody(req);
        const {scope,session} = current(id,body.scopeId);
        if (!configuration.configured) throw assistantError('ASSISTANT_NOT_CONFIGURED','科研助手模型未配置。',503);
        const text = typeof body.text==='string'?body.text.trim():'';
        if (!text || text.length>100_000) throw assistantError('ASSISTANT_BAD_MESSAGE','请输入 1 到 100000 字符的消息。',400);
        if (active.has(id)) throw assistantError('ASSISTANT_TURN_ACTIVE','当前已有一轮消息在生成。');
        const boundary = boundaryReply(session.turns,body.boundary);
        const controller = new AbortController();
        active.set(id,{controller,from:streams.cursor(scope)});
        let turn;
        try {turn = await sessions.addTurn(id,scope.scopeId,{role:'user',content:text,...(boundary?{boundary}:{})},{maxTurns:config.maxTurns});}
        catch(error) {if(active.get(id)?.controller===controller) active.delete(id);throw error;}
        sendJson(res,202,{turn});
        void finishTurn(scope,turn,controller);
      } else if (method==='POST' && /^\/api\/assistant\/confirmations\/[^/]+$/.test(pathname)) {
        const confirmationId = pathname.split('/').at(-1);
        const body = await readBody(req);
        const {scope} = current(body.sessionId,body.scopeId);
        const item = await sessions.resolveConfirmation(scope.id,scope.scopeId,confirmationId,body.decision, async confirmation=>{
          current(scope.id,scope.scopeId);
          if (!confirmAction) throw assistantError('ASSISTANT_ACTION_UNAVAILABLE','确认操作尚不可用。',503);
          return confirmAction(confirmation,scope,body.start);
        });
        current(scope.id,scope.scopeId);
        streams.publish(scope,'confirmation.resolved',{confirmation:item});
        sendJson(res,200,{confirmation:item});
      } else {
        sendJson(res,404,{error:{code:'ASSISTANT_ROUTE_MISSING',message:'科研助手接口不存在。'}});
      }
    } catch(error) {
      const {status,...failure} = asError(error);
      sendJson(res,status,{error:failure});
    }
    return true;
  }

  return {route,busy:()=>active.size>0,close(){
    for (const {controller} of active.values()) controller.abort();
    streams.closeAll();
  }};
}
