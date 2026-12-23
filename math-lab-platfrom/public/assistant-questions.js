// All labels are model output. Keep them as text, including math and user input.
export function renderQuestions(box,card,submit) {
  const {questions,roundId,round,settled,summary} = card;
  const review = card.status==='review';
  const doc = box.ownerDocument;
  function element(tag,className,text) {
    const node = doc.createElement(tag);
    node.className = className;
    if (text) node.textContent = text;
    return node;
  }
  const group = element('div','assistant-questions');
  if (review) group.className += ' assistant-review';
  const reply = (action,text)=>submit(text,roundId?{roundId,action}:undefined);
  let blocked = true;
  const top = element('div','assistant-round');
  const badge = review?'已完成 '+round+' 轮':'第 '+round+' 轮';
  if (roundId) {
    const stop = element('button','assistant-stop','结束澄清');
    stop.type = 'button';
    stop.onclick = ()=>{if (!blocked) return reply('stop','结束本次澄清，不生成方案。');};
    top.append(element('span','',badge),stop);
    group.append(top);
  }
  const footer = element('div','assistant-questions-footer');
  function controller(update) {
    group.append(footer);
    box.append(group);
    update();
    return {
      reveal() {
        const height = box.parentElement?.clientHeight;
        box.scrollIntoView?.({block:box.offsetHeight>height?'start':'nearest'});
      },
      textReply:roundId?{roundId,action:review?'revise':'answer'}:undefined,
      block(value) {blocked = value; update();},
      finish() {
        blocked = true;
        update();
        const details = element('details','assistant-previous-round');
        const title = element('summary','',review?'查看当时的边界摘要':roundId?badge+' · 查看问题':'查看之前的问题');
        details.append(title);
        if (review || settled) details.append(element('p','assistant-summary',review?summary:settled));
        for (const row of questions||[]) details.append(element('p','',row.question));
        group.replaceChildren(details);
      },
    };
  }
  if (review) {
    const feedback = element('textarea','assistant-custom');
    feedback.rows = 2;
    feedback.maxLength = 4000;
    feedback.placeholder = '有遗漏或想更改的条件？在这里补充…';
    feedback.setAttribute('aria-label','补充或修改研究边界');
    const approve = element('button','assistant-action','确认并生成方案');
    const revise = element('button','assistant-action','补充并继续');
    approve.type = revise.type = 'button';
    approve.onclick = ()=>{if (!approve.disabled) return reply('confirm','确认以上研究边界，请生成完整研究方案。');};
    revise.onclick = ()=>{if (!revise.disabled) return reply('revise','补充或修改研究边界：'+feedback.value.trim());};
    function update() {
      const editing = Boolean(feedback.value?.trim());
      approve.hidden = editing;
      approve.disabled = blocked || editing;
      revise.hidden = !editing;
      revise.disabled = blocked || !editing;
      feedback.disabled = blocked;
    }
    feedback.oninput = update;
    group.append(element('p','assistant-summary',summary),feedback);
    footer.append(element('small','assistant-progress','确认后仅生成草稿'),approve,revise);
    return controller(update);
  }
  if (settled) group.append(element('p','assistant-summary','已明确的条件\n'+settled));
  const send = element('button','assistant-action','提交回答');
  send.type = 'button';
  const count = element('small','assistant-progress');
  const answers = questions.map(({question,options,reason},index)=>{
    const field = element('fieldset','assistant-question');
    const legend = element('legend','',String(index+1)+'. '+question);
    const custom = element('textarea','assistant-custom');
    custom.rows = 2;
    custom.maxLength = 2000;
    custom.placeholder = '或填写自己的要求…';
    custom.setAttribute('aria-label',question+' 自定义要求');
    const answer = {question,field,value:''};
    field.append(legend);
    const choices = [...options,'暂时跳过'].map((label,i)=>{
      const button = element('button',i===options.length?'assistant-skip':'assistant-choice',label);
      button.type = 'button';
      button.setAttribute('aria-pressed','false');
      if (i===0) button.append(element('span','assistant-recommend','推荐'));
      button.onclick = ()=>{
        if (blocked) return;
        custom.value = '';
        select(i,label);
      };
      return button;
    });
    function select(index,value) {
      answer.value = value;
      choices.forEach((node,i)=>node.setAttribute('aria-pressed',String(i===index)));
      update();
    }
    custom.oninput = ()=>select(-1,custom.value.trim());
    field.append(...choices.slice(0,-1));
    if (reason) field.append(element('small','assistant-reason','推荐理由 · '+reason));
    field.append(custom,choices.at(-1));
    group.append(field);
    return answer;
  });
  function update() {
    const complete = answers.filter(row=>row.value).length;
    count.textContent = '已回答 '+complete+' / '+answers.length;
    send.disabled = blocked || complete!==answers.length;
    for (const {field} of answers) field.disabled = blocked;
  }
  send.onclick = ()=>{
    if (send.disabled) return;
    const text = answers.map(({question,value},i)=>(i+1)+'. '+question+' '+value).join('\n');
    return reply('answer',(roundId?'第 '+round+' 轮回答':'我的研究边界')+'\n'+text);
  };
  footer.append(count,send);
  return controller(update);
}
