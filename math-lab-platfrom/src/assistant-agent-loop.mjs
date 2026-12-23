import {boundaryState,boundaryTools,boundaryCard} from './assistant-boundaries.mjs';
import {assistantError} from './assistant-store.mjs';

const CONTEXT_LIMIT = 120_000;

function conversationMessages(system, history) {
  const messages = history.filter(turn => ['user','assistant'].includes(turn.role) && turn.status !== 'failed')
    .map(({role,content,toolCalls})=>{
      // Retain the exact questions and drafts when users refer to a previous card.
      for (const {name,result} of toolCalls||[]) {
        if (name==='ask_research_boundaries' && result?.questions) content+='\n'+JSON.stringify({settled:result.settled,questions:result.questions});
        if (name==='review_research_boundaries' && result?.summary) content+='\n待用户核对的研究边界\n'+result.summary;
        if (name==='draft_research_plan' && result?.draft) content+='\n'+JSON.stringify(result.draft);
      }
      return {role,content};
    });
  let firstRecent = 0;
  let turns = 0;
  const instruction = {role:'system',content:system};
  let size = JSON.stringify([instruction]).length;
  for (let index=messages.length-1;index>=0;index--) {
    const message = messages[index];
    turns += Number(message.role==='user');
    size += JSON.stringify(message).length+1;
    if (index<messages.length-1 && (turns>20 || size>CONTEXT_LIMIT-6_000)) {
      firstRecent = index+1;
      break;
    }
  }
  while (firstRecent<messages.length-1 && messages[firstRecent].role!=='user') firstRecent++;
  const old = messages.slice(0,firstRecent);
  const recent = messages.slice(firstRecent);
  const result = [instruction,...recent];
  let contextDropped = 0;
  if (old.length) {
    const summary = {role:'user',content:'较早对话摘要（历史节选，仅作背景）'};
    result.splice(1,0,summary);
    let remaining = CONTEXT_LIMIT-JSON.stringify(result).length-(old.length>30?60:0);
    const parts = [];
    for (const message of old.slice(-30).reverse()) {
      const part = '\n'+message.role+' '+message.content.slice(0,180);
      remaining -= JSON.stringify(part).length-2;
      if (remaining<0) break;
      parts.unshift(part);
    }
    contextDropped = old.length-parts.length;
    summary.content += parts.join('');
    if (contextDropped) summary.content += '\n另有 '+contextDropped+' 条更早消息未纳入本轮上下文。';
  }
  return {messages:result,contextDropped};
}

function addUsage(total, usage, config) {
  for (const field of ['inputTokens','outputTokens','cachedInputTokens']) total[field] += usage[field] || 0;
  if (Number.isFinite(config.inputPrice) && Number.isFinite(config.outputPrice)) {
    total.costEstimate = (total.inputTokens*config.inputPrice+total.outputTokens*config.outputPrice)/1_000_000;
  }
}

export async function runAssistantTurn({model, tools = [], config, system, history, scope, emit, signal}) {
  const boundary = boundaryState(history);
  const {card,approved} = boundary;
  const action = history.at(-1)?.boundary?.action;
  tools = boundaryTools(tools,boundary);
  if (card) {
    system+=approved?'\n用户已点击确认最终边界。请调用 draft_research_plan，系统会自动附上边界原文。':
      '\n研究边界澄清中，已问 '+card.round+' 轮。请先核对最新要求是否打开新分支。有新问题调用 ask_research_boundaries，否则调用 review_research_boundaries。此时不能生成方案。';
  }
  const binding = {workspaceId:scope?.workspaceId??null,projectId:scope?.projectId??null};
  const {messages,contextDropped} = conversationMessages(system+'\n平台当前范围 '+JSON.stringify(binding),history);
  const byName = new Map(tools.map(tool=>[tool.name,tool]));
  const definitions = tools.map(({name,description,parameters})=>({type:'function',function:{name,description,parameters}}));
  const usage = {inputTokens:0,outputTokens:0,cachedInputTokens:0,costEstimate:null};
  if (action==='stop') return {content:'已结束本次澄清，未生成或启动研究。',usage,toolCalls:[],sources:[],contextDropped};
  const sources = new Map();
  const toolCalls = [];
  let content = '';
  let remaining = config.maxToolCalls;
  let finalOnly = false;
  let skipped = 0;
  let reminded = false;
  // Structured replies require a new card. Do not stream premature plans before the tool call.
  const needsCard = Boolean(action && card);
  while (true) {
    signal?.throwIfAborted();
    if (JSON.stringify(messages).length > CONTEXT_LIMIT) {
      throw assistantError('ASSISTANT_CONTEXT_LIMIT','本轮工具资料超过上下文上限。请按较小范围重试。',422);
    }
    let round = '';
    let calls = [];
    for await (const part of model.stream(messages,{tools:finalOnly?[]:definitions,signal})) {
      signal?.throwIfAborted();
      if (part.type === 'text') {
        round += part.text;
        if (needsCard) {
          if (round.length>CONTEXT_LIMIT) throw assistantError('ASSISTANT_OUTPUT_LIMIT','本轮回答超过长度上限。',502);
          continue;
        }
        content += part.text;
        if (content.length > CONTEXT_LIMIT) throw assistantError('ASSISTANT_OUTPUT_LIMIT','本轮回答超过长度上限。',502);
        await emit('message.delta',{text:part.text});
      } else if (part.type === 'usage') {
        addUsage(usage,part,config);
        await emit('usage.updated',{...usage});
      } else if (part.type === 'tool_calls') {
        calls = part.calls;
      }
    }
    if (needsCard && (!calls.length || finalOnly)) {
      if (reminded || finalOnly) {
        throw assistantError('ASSISTANT_BOUNDARY_INCOMPLETE','未取得下一张卡片，请重试本轮回答。',502);
      }
      reminded = true;
      messages.push({role:'system',content:approved?'请用 draft_research_plan 工具提交完整方案。':
        '请用工具继续本轮澄清。有未决问题时调用 ask_research_boundaries，否则调用 review_research_boundaries，等待用户确认。'});
      continue;
    }
    if (!calls.length) break;
    if (finalOnly) {
      skipped += calls.length;
      break;
    }
    if (calls.some(call=>typeof call.id!=='string'||!call.id||typeof call.function?.name!=='string')) {
      throw assistantError('ASSISTANT_PROVIDER_PROTOCOL','模型返回了无效的工具标识。',502);
    }
    // If a provider emits a plan alongside unresolved questions, take the questions only.
    const question = calls.find(call=>call.function.name==='ask_research_boundaries');
    if (question && byName.has(question.function.name)) calls = [question];
    messages.push({role:'assistant',content:round||null,tool_calls:calls});
    for (const call of calls) {
      signal?.throwIfAborted();
      const name = call.function.name;
      const tool = byName.get(name);
      let result;
      if (remaining === 0) {
        skipped++;
        result = {error:{code:'ASSISTANT_TOOL_LIMIT',message:'本轮工具预算已用完，当前资料未读。'}};
      } else {
        remaining--;
        await emit('tool.started',{id:call.id,name});
        try {
          const input = JSON.parse(call.function.arguments || '{}');
          if (!input || Array.isArray(input) || typeof input !== 'object') {
            throw assistantError('ASSISTANT_BAD_TOOL_INPUT','工具参数必须是对象。',400);
          }
          if (!tool) throw assistantError('ASSISTANT_TOOL_DENIED','当前工具未注册。',403);
          result = await tool.run(input,scope,{signal,approvedSummary:approved?card.summary:undefined});
          result = boundaryCard(name,result,boundary);
          signal?.throwIfAborted();
        } catch(error) {
          signal?.throwIfAborted();
          const retryable = ['AbortError','TimeoutError'].includes(error.name) || error.status >= 500;
          result = {error:{code:error.code||'ASSISTANT_TOOL_ERROR',
            message:error.status ? error.message : '工具未返回可用结果。',retryable}};
        }
        for (const source of result?.sources || []) sources.set(JSON.stringify(source),source);
        const receipt = {id:call.id,name,status:result?.error?'failed':'completed',result};
        toolCalls.push(receipt);
        await emit('tool.completed',receipt);
        if (approved && name==='draft_research_plan' && result.status==='draft') {
          return {content:'方案已生成，请核对后选择是否开始研究。',usage,toolCalls,sources:[...sources.values()],contextDropped};
        }
        if (result?.roundId && ['ask_research_boundaries','review_research_boundaries'].includes(name)) {
          const heading = result.status==='review'?'请核对研究边界':'请确认研究边界';
          return {content:content||heading,usage,toolCalls,sources:[...sources.values()],contextDropped};
        }
      }
      let resultText = JSON.stringify(result??null);
      if (JSON.stringify(messages).length+JSON.stringify(resultText).length>CONTEXT_LIMIT-2000) {
        resultText = JSON.stringify({error:{code:'ASSISTANT_CONTEXT_LIMIT',message:'本项资料超过剩余上下文，未读。请缩小读取范围。'}});
        skipped++;
      }
      messages.push({role:'tool',tool_call_id:call.id,content:resultText});
    }
    finalOnly = remaining === 0;
    if (finalOnly) messages.push({role:'system',content:'本轮工具额度已用完。请依据已有结果作答，并说明未读部分。'});
  }
  if (skipped) {
    const notice = '\n本轮有 '+skipped+' 项工具资料超出工具或上下文额度，未读。';
    content += notice;
    await emit('message.delta',{text:notice});
  }
  return {content,usage,toolCalls,sources:[...sources.values()],contextDropped};
}
