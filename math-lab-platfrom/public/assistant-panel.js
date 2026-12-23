import {renderQuestions} from './assistant-questions.js';
import {renderMemoryAttribution} from './assistant-attribution.js';

const BASE = '/api/assistant';

async function request(path, body) {
  const response = await fetch(BASE+path,body===undefined?{}:{
    method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(body),
  });
  const value = await response.json();
  if (!response.ok) throw new Error(value.error?.message || '科研助手请求失败。');
  return value;
}

export function mountAssistantPanel({root,toggle,openConversation}) {
  const messages = root.querySelector('#assistantMessages');
  const form = root.querySelector('#assistantForm');
  const input = root.querySelector('#assistantPrompt');
  const status = root.querySelector('[data-assistant-status]');
  const usage = root.querySelector('[data-assistant-usage]');
  const retry = root.querySelector('[data-assistant-retry]');
  const close = root.querySelector('[data-assistant-close]');
  const send = form.querySelector('button[type=submit]');
  const doc = root.ownerDocument;
  const seen = new Set();
  const settled = new Set();
  const replies = new Map();
  const cards = new Map();
  let scope = null;
  let context = null;
  let contextKey = '';
  let stream = null;
  let generation = 0;
  let binding = Promise.resolve();
  let configured = false;
  let connected = false;
  let busy = false;
  let lastMessage = '';
  let lastBoundary;
  let questions = null;

  function controls() {
    input.disabled = !configured || !connected || busy;
    send.disabled = input.disabled;
    questions?.block(input.disabled);
    retry.disabled = busy || !connected;
  }

  function item(role,title,text='') {
    const box = doc.createElement('article');
    box.className = 'assistant-message';
    box.dataset.role = role;
    const heading = doc.createElement('strong');
    heading.textContent = title;
    const paragraph = doc.createElement('p');
    const textNode = doc.createTextNode(text);
    paragraph.append(textNode);
    box.append(heading,paragraph);
    const atEnd = messages.scrollHeight-messages.scrollTop-messages.clientHeight<70;
    messages.append(box);
    if (atEnd) messages.scrollTop = messages.scrollHeight;
    return {box,textNode};
  }

  function showUsage(value) {
    if (!value) return;
    usage.hidden = false;
    const estimate = value.costEstimate == null ? '费用未配置' : '估算 $'+value.costEstimate.toFixed(4);
    usage.textContent = '本轮 Token：输入 '+value.inputTokens+'，输出 '+value.outputTokens+' · '+estimate;
  }

  function showSources(box,sources) {
    if (!sources?.length) return;
    const details = doc.createElement('details');
    const title = doc.createElement('summary');
    title.textContent = '查看来源';
    details.append(title);
    for (const source of sources) {
      const target = typeof source.href==='string' && (/^\/api\/v2\/research\/projects\//.test(source.href)
        || /^https?:\/\//.test(source.href)) ? source.href : null;
      const link = doc.createElement(target?'a':'p');
      link.textContent = source.label || source.title || source.id || source.kind || '来源';
      if (target) {
        link.href = target;
        link.target = '_blank';
        link.rel = 'noopener noreferrer';
      }
      details.append(link);
    }
    box.append(details);
  }

  function clampText(value,limit) {
    const text = typeof value==='string' ? value : '';
    return {text:text.slice(0,limit),truncated:text.length>limit};
  }

  function toolPreview(result,name) {
    if (!result || typeof result!=='object') return null;
    if (name==='fetch_url' && typeof result.text==='string') {
      const body = clampText(result.text,600);
      return {label:'网页正文预览',rows:[{title:result.url||'正文',body:body.text,
        truncated:body.truncated||result.truncated===true}]};
    }
    const results = Array.isArray(result.results)?result.results:[];
    const rows = results.filter(row=>row && (typeof row.excerpt==='string' || typeof row.theorem==='string'))
      .slice(0,5).map(row=>{
        const theorem = typeof row.theorem==='string';
        const body = clampText(theorem?row.theorem:row.excerpt,theorem?600:200);
        return {title:clampText(row.title||row.theorem_id||row.arxiv_id||'检索结果',200).text,
          body:body.text,truncated:body.truncated};
      });
    if (!rows.length) return null;
    return {label:result.status==='retrieved_unverified'?'检索结果预览':'工具结果预览',rows};
  }

  function showContextNote(box,count) {
    if (!(count>0)) return;
    const note = doc.createElement('p');
    note.className = 'assistant-context-note';
    note.textContent = '本轮上下文省略了 '+count+' 条更早消息。';
    box.append(note);
  }

  function showTool(box,toolCall) {
    const result = toolCall.result;
    if ((toolCall.name==='ask_research_boundaries' && result?.status==='questions') ||
        (toolCall.name==='review_research_boundaries' && result?.status==='review')) {
      questions?.finish();
      questions = renderQuestions(box,result,(text,boundary)=>submit(text,{keepInput:true,boundary}));
      controls();
      return;
    }
    if (result?.status==='not_configured' || (result?.status==='draft' && !result.confirmationId)) {
      const note = doc.createElement('p');
      note.textContent = result.status==='draft' ? '研究方案草稿\n'+result.draft.plan : result.reason;
      box.append(note);
    }
    const preview = toolPreview(result,toolCall.name);
    if (preview) {
      const details = doc.createElement('details');
      details.className = 'assistant-tool-preview';
      const summary = doc.createElement('summary');
      summary.textContent = preview.label;
      details.append(summary);
      for (const row of preview.rows) {
        const title = doc.createElement('strong');
        title.textContent = row.title;
        const body = doc.createElement('p');
        body.textContent = row.body;
        details.append(title,body);
        if (row.truncated) {
          const mark = doc.createElement('small');
          mark.textContent = '（已截断）';
          details.append(mark);
        }
      }
      box.append(details);
    }
    const trace = result?.details || result;
    if (!trace?.memory_context && trace?.stale!==true) return;
    box.insertAdjacentHTML('beforeend',renderMemoryAttribution(scope?.projectId,trace.memory_context,{stale:trace.stale}));
  }

  function startSettings(box) {
    const settings = doc.createElement('div');
    settings.className = 'assistant-start-settings';
    const duration = doc.createElement('label');
    const minutes = doc.createElement('input');
    minutes.type = 'number';
    minutes.min = '1';
    minutes.max = '10080';
    minutes.value = '10';
    duration.append('时长（分钟）',minutes);
    const allocation = doc.createElement('label');
    const mode = doc.createElement('select');
    for (const [value,text] of [['delegated','自动安排分工'],['collaborative','每轮由我批准']]) {
      const option = doc.createElement('option');
      option.value = value;
      option.textContent = text;
      mode.append(option);
    }
    allocation.append('分工方式',mode);
    const note = doc.createElement('small');
    note.textContent = '开始后将题目和完整方案发送到新项目，使用 Codex 额度。';
    settings.append(duration,allocation,note);
    box.append(settings);
    return ()=>{
      const value = Number(minutes.value);
      if (!Number.isInteger(value)||value<1||value>10080) {
        minutes.focus();
        throw new Error('请输入 1 至 10080 之间的整数分钟。');
      }
      return {mode:mode.value,duration_seconds:value*60};
    };
  }

  function confirmation(card) {
    cards.get(card.id)?.remove();
    const label = {create_project:'创建研究项目',start_run:'启动研究',answer_human_question:'答复猫猫提问'}[card.kind] || card.kind;
    const plan = card.kind==='create_project' && card.canStart;
    const entry = item('assistant',plan?card.body.title:label,plan?card.body.problem:card.summary||'');
    if (plan) entry.box.className += ' assistant-plan';
    cards.set(card.id,entry.box);
    if (card.state!=='pending') {
      entry.textNode.appendData('\n'+({confirmed:card.result?.runId?'研究已启动':'已确认',cancelled:'已取消',expired:'已过期'}[card.state]||card.state));
      if (card.message) entry.textNode.appendData('\n'+card.message);
      if (card.result?.conversationId && openConversation) {
        const open = doc.createElement('button');
        open.type = 'button';
        open.textContent = '打开研究项目';
        open.onclick = async ()=>{
          try {await openConversation(card.result.conversationId);}
          catch(error) {status.textContent = error.message;}
        };
        entry.box.append(open);
      }
      return;
    }
    const buttons = doc.createElement('div');
    buttons.className = 'assistant-confirmation-buttons';
    const getStart = plan ? startSettings(entry.box) : null;
    const actions = plan ? [['start','开始研究'],['confirm','仅创建'],['cancel','取消']] : [['confirm','确认'],['cancel','取消']];
    const bound = scope;
    for (const [decision,label] of actions) {
      const button = doc.createElement('button');
      button.type = 'button';
      button.textContent = label;
      if (decision===actions[0][0]) button.className = 'assistant-action';
      button.onclick = async () => {
        if (button.disabled || scope!==bound || root.hidden || cards.get(card.id)!==entry.box) return;
        const current = scope;
        for (const child of buttons.children) child.disabled = true;
        try {
          const value = await request('/confirmations/'+encodeURIComponent(card.id),{
            sessionId:current.id,scopeId:current.scopeId,decision:decision==='start'?'confirm':decision,
            ...(decision==='start'?{start:getStart()}:{}),
          });
          if (scope===current) {
            entry.box.remove();
            confirmation(value.confirmation);
            const result = value.confirmation.result;
            if (decision==='start' && result?.runId && result.conversationId && openConversation && !root.hidden) {
              await openConversation(result.conversationId);
              if (!root.hidden) display(false);
            }
          }
        } catch(error) {
          if (scope===current) status.textContent = error.message;
        } finally {
          for (const child of buttons.children) child.disabled = false;
        }
      };
      buttons.append(button);
    }
    entry.box.append(buttons);
    if (plan) entry.box.scrollIntoView?.({block:'nearest'});
  }

  function showTurn(turn) {
    if (seen.has(turn.id)) return;
    seen.add(turn.id);
    const entry = item(turn.role,turn.role==='user'?'你':'科研助手',turn.content);
    if (turn.role==='user') {
      lastMessage = turn.content;
      lastBoundary = turn.boundary;
      questions?.finish();
      questions = null;
    }
    else {
      if (turn.replyTo) settled.add(turn.replyTo);
      showSources(entry.box,turn.sources);
      for (const toolCall of turn.toolCalls||[]) {
        showTool(entry.box,toolCall);
        const id = toolCall.result?.confirmationId;
        const card = id && scope.pendingConfirmations.find(row=>row.id===id);
        if (card) confirmation(card);
      }
      showContextNote(entry.box,turn.contextDropped);
      showUsage(turn.usage);
      retry.hidden = turn.status!=='failed';
    }
  }

  function currentReply(turnId) {
    if (!replies.has(turnId)) replies.set(turnId,item('assistant','科研助手'));
    return replies.get(turnId);
  }

  function startStream(session,streamCursor) {
    const query = new URLSearchParams({sessionId:session.id,scopeId:session.scopeId});
    if (Number.isSafeInteger(streamCursor)) query.set('after',String(streamCursor));
    const opened = new EventSource(BASE+'/stream?'+query);
    stream = opened;
    function on(type,callback) {
      opened.addEventListener(type,event=>{
        if (stream===opened) callback(JSON.parse(event.data));
      });
    }
    on('session.ready',()=>{
      connected = true;
      status.textContent = '';
      controls();
    });
    on('turn.started',({turn})=>{if(!settled.has(turn.id)){showTurn(turn);busy=true;retry.hidden=true;controls();}});
    on('message.delta',({turnId,text})=>{if(!settled.has(turnId))currentReply(turnId).textNode.appendData(text);});
    on('usage.updated',showUsage);
    on('tool.started',({name})=>{
      status.textContent = ({ask_research_boundaries:'正在整理问题…',review_research_boundaries:'正在核对各轮决定…',draft_research_plan:'正在生成方案…'})[name] || '读取 '+name+'…';
    });
    on('tool.completed',toolCall=>{
      status.textContent = '';
      if(!settled.has(toolCall.turnId)) showTool(currentReply(toolCall.turnId).box,toolCall);
    });
    on('confirmation.requested',({confirmation:card})=>confirmation(card));
    on('confirmation.resolved',({confirmation:card})=>confirmation(card));
    on('turn.completed',({turnId,turn})=>{
      if(!settled.has(turnId)){
        const entry = currentReply(turnId);
        entry.textNode.data = turn.content;
        showSources(entry.box,turn.sources);
        showContextNote(entry.box,turn.contextDropped);
        settled.add(turnId);
      }
      showUsage(turn.usage);
      busy = false;
      status.textContent = '';
      controls();
      questions?.reveal();
    });
    on('turn.failed',({turnId,error})=>{
      if(!settled.has(turnId)){
        currentReply(turnId).textNode.appendData('\n'+error.message);
        settled.add(turnId);
      }
      busy = false;
      status.textContent = error.message;
      retry.hidden = !lastMessage;
      controls();
    });
    on('stream.error',()=>{if(!root.hidden) reset();});
    opened.onerror = ()=>{
      if (stream!==opened) return;
      connected = false;
      status.textContent = '连接中断，正在重连…';
      controls();
    };
  }

  function reset() {
    const token = ++generation;
    stream?.close();
    stream = null;
    scope = null;
    connected = false;
    configured = false;
    busy = false;
    lastMessage = '';
    lastBoundary = undefined;
    input.value = '';
    usage.hidden = true;
    retry.hidden = true;
    questions = null;
    messages.replaceChildren();
    seen.clear();
    settled.clear();
    replies.clear();
    cards.clear();
    controls();
    status.textContent = context?.workspaceId ? '正在读取会话…' : '请先选择工作区。';
    if (!context?.workspaceId) return;
    const selected = context;
    binding = binding.catch(()=>{}).then(async()=>{
      if (token!==generation) return;
      const {session,configuration,turnActive,streamCursor} = await request('/sessions',{
        workspaceId:selected.workspaceId,conversationId:selected.conversationId,
      });
      if (token!==generation) return;
      scope = session;
      if (root.hidden) return;
      for (const turn of session.turns) showTurn(turn);
      for (const card of session.pendingConfirmations) {
        if (!cards.has(card.id)) confirmation(card);
      }
      configured = configuration.configured;
      busy = turnActive === true;
      if (configured) startStream(session,streamCursor);
      else status.textContent = '模型未配置。请在本地配置 '+configuration.missing.join('、')+'。';
      controls();
      questions?.reveal();
    }).catch(error=>{if (token===generation) status.textContent = error.message;});
  }

  async function submit(text,{keepInput=false,boundary}={}) {
    if (!scope || !configured || !connected || busy || !text) return;
    const current = scope;
    busy = true;
    if (boundary) status.textContent = boundary.action==='confirm'?'正在生成研究方案…':'正在核对研究边界…';
    retry.hidden = true;
    controls();
    try {
      const {turn} = await request('/sessions/'+encodeURIComponent(current.id)+'/messages',{scopeId:current.scopeId,text,boundary});
      if (scope===current) {
        showTurn(turn);
        if (!keepInput) input.value = '';
      }
    } catch(error) {
      if (scope!==current) return;
      status.textContent = error.message;
      lastMessage = text;
      lastBoundary = boundary;
      retry.hidden = false;
      busy = false;
      controls();
    }
  }

  function display(open) {
    root.hidden = !open;
    root.parentElement.classList.toggle('assistant-open',open);
    toggle.setAttribute('aria-expanded',String(open));
    if (open) {reset();close.focus();}
    else {stream?.close();stream=null;toggle.focus();}
  }

  toggle.onclick = ()=>display(root.hidden);
  close.onclick = ()=>display(false);
  root.onkeydown = event=>{if(event.key==='Escape')display(false);};
  form.onsubmit = event=>{event.preventDefault();void submit(input.value.trim(),{boundary:questions?.textReply});};
  retry.onclick = ()=>void submit(lastMessage,{boundary:lastBoundary});
  return {setContext(next) {
    const key = JSON.stringify(next);
    if (key===contextKey) return;
    context = next;
    contextKey = key;
    if (!root.hidden || scope) reset();
  }};
}
