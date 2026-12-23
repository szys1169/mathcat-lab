import test from 'node:test';
import assert from 'node:assert/strict';
import {mountAssistantPanel} from '../public/assistant-panel.js';

class StubText {
  constructor(text) { this.data = String(text); }
  get textContent() { return this.data; }
  set textContent(value) { this.data = String(value); }
  appendData(value) { this.data += value; }
}

class StubElement {
  constructor(doc,tag) {
    this.ownerDocument = doc;
    this.tagName = String(tag).toUpperCase();
    this.children = [];
    this.attributes = {};
    this.dataset = {};
    this.className = '';
    this.hidden = false;
    this.disabled = false;
    this.parentNode = null;
    this.scrollHeight = 0;
    this.scrollTop = 0;
    this.clientHeight = 0;
  }
  append(...nodes) {
    for (const node of nodes) {
      const child = typeof node === 'string' ? new StubText(node) : node;
      child.parentNode = this;
      this.children.push(child);
    }
  }
  insertAdjacentHTML(_position,html) { this.append(html); }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
  remove() {
    const parent = this.parentNode;
    if (parent) {
      const at = parent.children.indexOf(this);
      if (at >= 0) parent.children.splice(at,1);
    }
    this.parentNode = null;
  }
  setAttribute(name,value) { this.attributes[name] = String(value); }
  getAttribute(name) { return this.attributes[name] ?? null; }
  addEventListener() {}
  focus() {}
  get textContent() { return this.children.map(child => child.textContent).join(''); }
  set textContent(value) { this.children = [new StubText(value)]; }
  querySelector(selector) {
    for (const child of this.children) {
      if (child instanceof StubElement) {
        if (matches(child,selector)) return child;
        const found = child.querySelector(selector);
        if (found) return found;
      }
    }
    return null;
  }
  findAll(predicate,found = []) {
    for (const child of this.children) {
      if (!(child instanceof StubElement)) continue;
      if (predicate(child)) found.push(child);
      child.findAll(predicate,found);
    }
    return found;
  }
}

function matches(element,selector) {
  const id = /^#([\w-]+)$/.exec(selector);
  if (id) return element.id === id[1];
  const data = /^\[data-([\w-]+)\]$/.exec(selector);
  if (data) {
    const key = data[1].replace(/-(\w)/g,(_match,letter)=>letter.toUpperCase());
    return element.dataset[key] !== undefined;
  }
  const tagged = /^([a-z]+)\[type=(\w+)\]$/.exec(selector);
  if (tagged) return element.tagName === tagged[1].toUpperCase() && element.type === tagged[2];
  return false;
}

function buildPanel() {
  const doc = {createElement:tag => new StubElement(doc,tag),createTextNode:text => new StubText(text)};
  const root = new StubElement(doc,'aside');
  root.id = 'researchAssistant';
  root.hidden = true;
  root.parentElement = {classList:{toggle(){}}};
  const messages = new StubElement(doc,'div');
  messages.id = 'assistantMessages';
  const form = new StubElement(doc,'form');
  form.id = 'assistantForm';
  const submit = new StubElement(doc,'button');
  submit.type = 'submit';
  form.append(submit);
  const input = new StubElement(doc,'textarea');
  input.id = 'assistantPrompt';
  const status = new StubElement(doc,'p');
  status.dataset.assistantStatus = '';
  const usage = new StubElement(doc,'p');
  usage.dataset.assistantUsage = '';
  usage.hidden = true;
  const retry = new StubElement(doc,'button');
  retry.dataset.assistantRetry = '';
  retry.hidden = true;
  const close = new StubElement(doc,'button');
  close.dataset.assistantClose = '';
  const toggle = new StubElement(doc,'button');
  root.append(messages,form,input,status,usage,retry,close);
  return {doc,root,messages,form,input,status,usage,retry,close,toggle};
}

function detailBlocks(stub) {
  return stub.root.findAll(element => element.tagName === 'DETAILS');
}

test('tool results render bounded, readable previews instead of raw JSON', async t => {
  const {root,messages,toggle} = buildPanel();
  const originalFetch = global.fetch;
  const originalEventSource = global.EventSource;
  const sources = [];
  global.EventSource = class {
    constructor(url) { this.url = url; sources.push(this); }
    addEventListener() {}
    close() {}
  };
  global.fetch = async () => ({
    ok:true,
    json:async () => ({session:{id:'s',scopeId:'sc',turns:[{
      id:'t1',role:'assistant',content:'Read the page.',contextDropped:12,
      toolCalls:[
        {id:'web',name:'fetch_url',status:'completed',result:{
          url:'https://paper.example/sums',text:'A'.repeat(700),truncated:true,
          sources:[{kind:'web',id:'https://paper.example/sums',href:'https://paper.example/sums',label:'paper.example'}],
        }},
        {id:'search',name:'web_search',status:'completed',result:{
          status:'retrieved_unverified',
          results:[{title:'Summation identity',url:'https://paper.example/sums',excerpt:'B'.repeat(300)}],
        }},
        {id:'theorem',name:'search_theorems',status:'completed',result:{
          status:'retrieved_unverified',
          results:[{title:'Finite sum lemma',theorem:'C'.repeat(700),arxiv_id:'2401.00001'}],
        }},
        {id:'off',name:'web_search',status:'completed',result:{
          mode:'known_urls_only',status:'not_configured',reason:'搜索服务未配置。',
        }},
      ],
    }],pendingConfirmations:[]},configuration:{configured:true,missing:[]},turnActive:false,streamCursor:0}),
  });
  t.after(() => {
    global.fetch = originalFetch;
    global.EventSource = originalEventSource;
  });
  const panel = mountAssistantPanel({root,toggle,openConversation:async()=>{}});
  panel.setContext({workspaceId:'w',conversationId:'c'});
  toggle.onclick();
  await new Promise(resolve => setTimeout(resolve,0));
  await new Promise(resolve => setTimeout(resolve,0));

  const text = messages.textContent;
  const blocks = detailBlocks({root});
  assert.ok(blocks.length >= 3, 'each tool result preview must be a collapsible details block');
  assert.doesNotMatch(text, /"status":|\{"results"/, 'raw tool JSON must not be printed');
  assert.match(text, /搜索服务未配置。/, 'not_configured keeps its readable text');
  assert.ok(text.includes('A'.repeat(600)), 'page text preview keeps its first 600 characters');
  assert.ok(!text.includes('A'.repeat(601)), 'page text preview is bounded to 600 characters');
  assert.match(text, /已截断/, 'truncated page text is labeled');
  assert.match(text, /Summation identity/);
  assert.ok(text.includes('B'.repeat(200)) && !text.includes('B'.repeat(201)), 'search excerpt is bounded to 200 characters');
  assert.match(text, /Finite sum lemma/);
  assert.ok(text.includes('C'.repeat(600)) && !text.includes('C'.repeat(601)), 'theorem text is bounded to 600 characters');
  assert.match(text, /paper\.example/, 'source links are still shown');
  assert.match(text, /本轮上下文省略了 12 条更早消息/, 'the sidebar shows how many older messages were dropped');
  assert.equal(sources.length, 1);
});

test('boundary questions are answered inline with a choice and a custom requirement in one user turn', async t=>{
  const {root,messages,toggle} = buildPanel();
  const before = {fetch:global.fetch,EventSource:global.EventSource};
  t.after(()=>Object.assign(global,before));
  const sent = [];
  global.EventSource = class {
    addEventListener(type,fn) { if(type==='session.ready') queueMicrotask(()=>fn({data:'{}'})); }
    close() {}
  };
  const questions = [
    {question:'级数范围？',options:['有限和','无限和'],reason:'先确定项数'},
    {question:'如何验收？',options:['数值验证','归纳证明']},
  ];
  const session = {id:'s',scopeId:'scope',pendingConfirmations:[],turns:[{id:'a',role:'assistant',
    content:'确认研究边界',toolCalls:[{name:'ask_research_boundaries',result:{status:'questions',questions}}]}]};
  global.fetch = async (url,options)=>({ok:true,json:async()=>{
    if (url.endsWith('/sessions')) return {session,configuration:{configured:true}};
    const body = JSON.parse(options.body);
    sent.push(body);
    return {turn:{role:'user',id:'answer',content:body.text}};
  }});
  const panel = mountAssistantPanel({root,toggle});
  panel.setContext({workspaceId:'w'});
  toggle.onclick();
  await new Promise(resolve=>setImmediate(resolve));
  const buttons = messages.findAll(el=>el.tagName==='BUTTON');
  const submit = buttons.find(el=>el.textContent==='提交回答');
  assert.ok(submit);
  assert.equal(submit.disabled,true);
  buttons.find(el=>el.textContent.includes('有限和')).onclick();
  const custom = messages.findAll(el=>el.tagName==='TEXTAREA')[1];
  custom.value = '仅允许初等代数证明';
  custom.oninput();
  assert.equal(submit.disabled,false);
  await submit.onclick();
  assert.equal(sent.length,1);
  assert.equal(sent[0].scopeId,'scope');
  assert.match(sent[0].text,/级数范围？.*有限和/);
  assert.match(sent[0].text,/如何验收？.*仅允许初等代数证明/);
  assert.ok(submit.disabled);
});

test('plan card submits the chosen budget once and opens the linked research conversation',async t=>{
  const {root,messages,toggle} = buildPanel();
  const before = {fetch:global.fetch,EventSource:global.EventSource};
  t.after(()=>Object.assign(global,before));
  const sent = [], opened = [];
  const card = {id:'plan',kind:'create_project',state:'pending',canStart:true,
    summary:'等比和\n问题\n研究方案\n归纳',body:{title:'等比和',problem:'问题\n研究方案\n归纳'}};
  global.fetch = async (url,options)=>({ok:true,json:async()=>{
    if (url.endsWith('/sessions')) return {session:{id:'s',scopeId:'scope',turns:[],pendingConfirmations:[card]},
      configuration:{configured:false,missing:['key']}};
    sent.push(JSON.parse(options.body));
    return {confirmation:{...card,state:'confirmed',result:{conversationId:'created',runId:'started'}}};
  }});
  const panel = mountAssistantPanel({root,toggle,openConversation:async id=>opened.push(id)});
  panel.setContext({workspaceId:'w'});
  toggle.onclick();
  await new Promise(resolve=>setImmediate(resolve));
  const start = messages.findAll(el=>el.textContent==='开始研究' && el.tagName==='BUTTON')[0];
  assert.ok(start);
  messages.findAll(el=>el.type==='number')[0].value='8';
  messages.findAll(el=>el.tagName==='SELECT')[0].value='collaborative';
  await Promise.all([start.onclick(),start.onclick()]);
  assert.deepEqual(sent,[{sessionId:'s',scopeId:'scope',decision:'confirm',start:{mode:'collaborative',duration_seconds:480}}]);
  assert.deepEqual(opened,['created']);
});

test('a later round shows prior decisions and a review can be amended before confirming the current version',async t=>{
  const {root,messages,toggle} = buildPanel();
  const before = {fetch:global.fetch,EventSource:global.EventSource};
  t.after(()=>Object.assign(global,before));
  const sent = [];
  global.EventSource = class {
    addEventListener(type,fn) { if(type==='session.ready') queueMicrotask(()=>fn({data:'{}'})); }
    close() {}
  };
  const session = {id:'s',scopeId:'scope',pendingConfirmations:[],turns:[]};
  global.fetch = async (url,options)=>({ok:true,json:async()=>{
    if (url.endsWith('/sessions')) return {session,configuration:{configured:true}};
    const body = JSON.parse(options.body);
    sent.push(body);
    const turn = {role:'user',id:'u'+sent.length,content:body.text,boundary:body.boundary};
    session.turns.push(turn);
    return {turn};
  }});
  const panel = mountAssistantPanel({root,toggle});
  panel.setContext({workspaceId:'w'});
  const restore = async (name,result)=>{
    session.turns.push({id:result.roundId,role:'assistant',content:'请核对',toolCalls:[{name,result}]});
    if (!root.hidden) toggle.onclick();
    toggle.onclick();
    await new Promise(resolve=>setImmediate(resolve));
  };
  const button = text=>messages.findAll(el=>el.tagName==='BUTTON'&&el.textContent.includes(text)).at(-1);
  await restore('ask_research_boundaries',{status:'questions',roundId:'q2',round:2,settled:'只研究实数',
    questions:[{question:'误差？',options:['0.001','0.01']}]});
  assert.match(messages.textContent,/第 2 轮/);
  assert.match(messages.textContent,/只研究实数/);
  button('0.001').onclick();
  await button('提交回答').onclick();
  assert.deepEqual(sent[0].boundary,{roundId:'q2',action:'answer'});
  await restore('review_research_boundaries',{status:'review',roundId:'r1',round:2,summary:'实数范围，误差 0.001'});
  assert.match(messages.textContent,/实数范围，误差 0.001/);
  const change = messages.findAll(el=>el.tagName==='TEXTAREA').at(-1);
  change.value = '还要研究复数';
  change.oninput();
  assert.ok(button('确认并生成方案').disabled);
  await button('补充并继续').onclick();
  assert.deepEqual(sent[1].boundary,{roundId:'r1',action:'revise'});
  assert.match(sent[1].text,/还要研究复数/);
  await restore('review_research_boundaries',{status:'review',roundId:'r2',round:3,summary:'实数与复数，误差 0.001'});
  await button('确认并生成方案').onclick();
  assert.deepEqual(sent[2].boundary,{roundId:'r2',action:'confirm'});
});
