import {assistantError} from './assistant-store.mjs';
import {deadlineSignal} from './assistant-deadline.mjs';

function modelUrl(value) {
  let url;
  try { url = new URL(value); } catch {}
  if (!url || !['https:','http:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) {
    throw assistantError('ASSISTANT_CONFIG_INVALID','请配置有效的 ASSISTANT_BASE_URL。',503);
  }
  const pathname = url.pathname.replace(/\/+$/,'');
  url.pathname = pathname.endsWith('/chat/completions') ? pathname : pathname+'/chat/completions';
  return url;
}

async function* dataFrames(body) {
  const decoder = new TextDecoder();
  let buffer = '';
  let data = [];
  let size = 0;
  for await (const chunk of body) {
    buffer += decoder.decode(chunk,{stream:true});
    let next;
    while ((next = buffer.indexOf('\n')) !== -1) {
      const line = buffer.slice(0,next).replace(/\r$/,'');
      buffer = buffer.slice(next+1);
      if (!line) {
        if (data.length) yield data.join('\n');
        data = [];
        size = 0;
      } else if (line.startsWith('data:')) {
        const fragment = line.slice(5).replace(/^ /,'');
        data.push(fragment);
        size += fragment.length;
      }
      if (size > 2_000_000) throw assistantError('ASSISTANT_PROVIDER_FRAME_LIMIT','模型返回的单帧过大。',502);
    }
    if (size+buffer.length > 2_000_000) throw assistantError('ASSISTANT_PROVIDER_FRAME_LIMIT','模型返回的单帧过大。',502);
  }
}

function tokenCount(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : 0;
}

export function createAssistantModel(config,{fetchImpl = fetch} = {}) {
  return {
    async *stream(messages,{tools = [],signal} = {}) {
      if (config.missing?.length) throw assistantError('ASSISTANT_NOT_CONFIGURED','科研助手模型未配置。',503);
      const {signal:requestSignal} = deadlineSignal(config.timeoutMs,signal);
      const endpoint = modelUrl(config.baseUrl);
      const response = await fetchImpl(endpoint.href,{
        method:'POST',redirect:'error',signal:requestSignal,
        headers:{authorization:'Bearer '+config.apiKey,'content-type':'application/json',accept:'text/event-stream'},
        body:JSON.stringify({model:config.model,messages,stream:true,stream_options:{include_usage:true},
          ...(endpoint.origin==='https://api.deepseek.com' ? {thinking:{type:'disabled'}} : {}),
          ...(tools.length ? {tools} : {})}),
      });
      if (!response.ok || !response.body) {
        throw assistantError('ASSISTANT_PROVIDER_ERROR','模型请求失败（HTTP '+response.status+'）。',502);
      }
      const calls = new Map();
      let finished = false;
      for await (const data of dataFrames(response.body)) {
        if (data === '[DONE]') {
          finished = true;
          break;
        }
        const chunk = JSON.parse(data);
        if (chunk.error) throw assistantError('ASSISTANT_PROVIDER_ERROR','模型服务返回错误。',502);
        const choice = chunk.choices?.[0];
        if (choice?.finish_reason) finished = true;
        const delta = choice?.delta;
        if (typeof delta?.content === 'string' && delta.content) yield {type:'text',text:delta.content};
        for (const part of delta?.tool_calls || []) {
          if (!Number.isSafeInteger(part.index) || part.index < 0) {
            throw assistantError('ASSISTANT_PROVIDER_PROTOCOL','模型返回了无效的工具调用。',502);
          }
          const call = calls.get(part.index) || {id:'',type:'function',function:{name:'',arguments:''}};
          if (typeof part.id === 'string') call.id = part.id;
          if (typeof part.function?.name === 'string') call.function.name += part.function.name;
          if (typeof part.function?.arguments === 'string') call.function.arguments += part.function.arguments;
          calls.set(part.index,call);
        }
        if (chunk.usage) yield {type:'usage',inputTokens:tokenCount(chunk.usage.prompt_tokens),
          outputTokens:tokenCount(chunk.usage.completion_tokens),
          cachedInputTokens:tokenCount(chunk.usage.prompt_tokens_details?.cached_tokens ?? chunk.usage.prompt_cache_hit_tokens)};
      }
      if (!finished) throw assistantError('ASSISTANT_PROVIDER_INTERRUPTED','模型流在完成前断开，请重试。',502);
      if (calls.size) yield {type:'tool_calls',calls:[...calls].sort(([a],[b])=>a-b).map(([,call])=>call)};
    },
  };
}
