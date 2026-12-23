import {randomUUID} from 'node:crypto';
import {assistantError} from './assistant-store.mjs';

const ask = 'ask_research_boundaries';
const review = 'review_research_boundaries';
const draft = 'draft_research_plan';
const normalize = text=>text.normalize('NFKC').replace(/[\s?？。！!]+/g,'').toLowerCase();

// Rebuild from project-scoped, persisted turns, including after a reconnect.
export function boundaryState(history) {
  let card = null;
  const asked = new Set();
  for (const turn of history) {
    if (turn.boundary?.action==='stop') {
      card = null;
      asked.clear();
    }
    for (const {name,result} of turn.toolCalls||[]) {
      if (name===draft && result?.status==='draft') {
        card = null;
        asked.clear();
      } else if ((name===ask || name===review) && result?.roundId) {
        card = result;
        for (const row of card.questions||[]) asked.add(normalize(row.question));
      }
    }
  }
  const reply = history.at(-1)?.boundary;
  const approved = card?.status==='review' && reply?.roundId===card.roundId && reply.action==='confirm';
  return {card,asked,approved};
}

export function boundaryReply(history,reply) {
  if (reply===undefined) return undefined;
  const {card} = boundaryState(history);
  const latest = history.at(-1);
  const retry = latest?.status==='failed' && history.at(-2)?.boundary;
  const allowed = card?.status==='review'?['confirm','revise','stop']:['answer','stop'];
  if (!card || card.roundId!==reply?.roundId || !allowed.includes(reply.action) ||
      !(latest?.toolCalls?.some(call=>call.result?.roundId===card.roundId) ||
        (retry && retry.roundId===card.roundId && retry.action===reply.action))) {
    throw assistantError('ASSISTANT_BOUNDARY_STALE','这轮问题已更新，请重新打开助手查看最新一轮。',409);
  }
  return {roundId:card.roundId,action:reply.action};
}

export function boundaryTools(tools,{card,approved}) {
  if (!card) return tools.filter(tool=>tool.name!==review);
  const disabled = approved ? [ask,review,'start_run'] : [draft,'create_project','start_run'];
  return tools.filter(tool=>!disabled.includes(tool.name));
}

export function boundaryCard(name,result,{card,asked}) {
  if (name!==ask && name!==review) return result;
  if (name===ask) {
    const seen = new Set(asked);
    result.questions = result.questions.filter(({question})=>{
      const key = normalize(question);
      if (!key || seen.has(key)) return false;
      seen.add(key);
      return true;
    });
    if (!result.questions.length) {
      throw assistantError('ASSISTANT_BOUNDARY_REPEATED','这些问题已经提出。请只追问新增分支，若无未决问题则汇总边界。',400);
    }
  }
  return {...result,roundId:randomUUID(),round:(card?.round||0)+Number(name===ask)};
}
