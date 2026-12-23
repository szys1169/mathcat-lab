import http from 'node:http';
import https from 'node:https';
import {lookup} from 'node:dns/promises';
import {BlockList,isIP} from 'node:net';
import {Readable} from 'node:stream';
import {readLimitedText} from './limited-text.mjs';
import {assistantError} from './assistant-store.mjs';
import {withDeadline} from './assistant-deadline.mjs';
import {tool} from './assistant-tools-read.mjs';

const WEB_LIMIT = 2_000_000;
const ipv4Restricted = new BlockList();
for (const [prefix,bits] of [
  ['0.0.0.0',8],['10.0.0.0',8],['100.64.0.0',10],['127.0.0.0',8],['169.254.0.0',16],
  ['172.16.0.0',12],['192.0.0.0',24],['192.0.2.0',24],['192.88.99.0',24],['192.168.0.0',16],
  ['198.18.0.0',15],['198.51.100.0',24],['203.0.113.0',24],['224.0.0.0',3],
]) ipv4Restricted.addSubnet(prefix,bits);
const ipv6Global = new BlockList();
ipv6Global.addSubnet('2000::',3,'ipv6');
const ipv6Restricted = new BlockList();
for (const [prefix,bits] of [['2001::',23],['2001:db8::',32],['2002::',16],['3fff::',20]]) {
  ipv6Restricted.addSubnet(prefix,bits,'ipv6');
}

function denied() {
  return assistantError('ASSISTANT_WEB_ADDRESS_DENIED','只允许抓取公网 HTTP 或 HTTPS 文本页面。',403);
}

function httpUrl(value,base) {
  let url;
  try {url = new URL(value,base);} catch {throw denied();}
  if (!['http:','https:'].includes(url.protocol)||!url.hostname||url.username||url.password) throw denied();
  url.hash = '';
  return url;
}

function publicIp(address) {
  const family = isIP(address);
  if (family===4) return !ipv4Restricted.check(address);
  return family===6 && ipv6Global.check(address,'ipv6') && !ipv6Restricted.check(address,'ipv6');
}

async function verifiedAddress(url,resolve,signal) {
  const host = url.hostname.replace(/^\[|\]$/g,'');
  const family = isIP(host);
  if (family) {
    if (!publicIp(host)) throw denied();
    return {address:host,family};
  }
  signal.throwIfAborted();
  let abort;
  const cancelled = new Promise((_resolve,reject)=>{
    abort = ()=>reject(signal.reason);
    signal.addEventListener('abort',abort,{once:true});
  });
  try {
    const addresses = await Promise.race([resolve(host,{all:true,verbatim:true}),cancelled]);
    if (!addresses?.length || addresses.some(row=>!publicIp(row.address))) throw denied();
    return addresses.find(row=>row.family===4)||addresses[0];
  } finally {signal.removeEventListener('abort',abort);}
}

function pinnedRequest(url,address,signal) {
  return new Promise((resolve,reject)=>{
    const client = url.protocol==='https:'?https:http;
    const request = client.request(url,{
      method:'GET',agent:false,family:address.family,signal,
      headers:{accept:'text/html, text/plain, text/markdown, application/json;q=0.5','accept-encoding':'identity'},
      lookup:(_hostname,options,callback)=>{
        if (options.all) callback(null,[address]);
        else callback(null,address.address,address.family);
      },
    },response=>resolve({
      status:response.statusCode,ok:response.statusCode>=200&&response.statusCode<300,
      headers:new Headers(response.headers),body:Readable.toWeb(response),
    }));
    request.once('error',reject);
    request.end();
  });
}

function pageText(html) {
  return html.replace(/<!--[\s\S]*?(?:-->|$)/g,' ')
    .replace(/<(script|style|template)\b[^>]*>[\s\S]*?(?:<\/\1\s*>|$)/gi,' ')
    .replace(/<\/(?:p|div|li|h[1-6])\s*>|<br\s*\/?>/gi,'\n')
    .replace(/<[^>]+>/g,' ')
    .replace(/&(amp|lt|gt|quot|apos|nbsp);/g,(_tag,name)=>({amp:'&',lt:'<',gt:'>',quot:'"',apos:"'",nbsp:' '})[name])
    .replace(/[ \t]+/g,' ').replace(/\n\s*\n+/g,'\n\n').trim();
}

async function fetchPage(value,{resolve,open,timeoutMs,signal}) {
  let url = httpUrl(value);
  return withDeadline(async combined=>{
    for (let redirects=0;redirects<=5;redirects++) {
      const address = await verifiedAddress(url,resolve,combined);
      const response = await open(url,address,combined);
      if ([301,302,303,307,308].includes(response.status)) {
        await response.body?.cancel();
        if (redirects===5) throw assistantError('ASSISTANT_WEB_REDIRECT_LIMIT','网页重定向次数过多。',422);
        const destination = response.headers.get('location');
        if (!destination) throw assistantError('ASSISTANT_WEB_UNAVAILABLE','网页没有返回重定向目标。',502);
        url = httpUrl(destination,url);
        continue;
      }
      const mediaType = (response.headers.get('content-type')||'').split(';')[0].toLowerCase();
      const encoding = response.headers.get('content-encoding');
      if (!response.ok || !/^(text\/|application\/json$)/.test(mediaType) || encoding&&encoding!=='identity') {
        await response.body?.cancel();
        throw assistantError('ASSISTANT_WEB_UNAVAILABLE','网页没有返回可读取的文本。',502);
      }
      const content = await readLimitedText(response,WEB_LIMIT);
      const text = mediaType==='text/html'?pageText(content.text):content.text;
      return {url:url.href,text:text.slice(0,24_000),truncated:content.truncated||text.length>24_000,
        sources:[{kind:'web',id:url.href,href:url.href,label:url.hostname}]};
    }
  },{timeoutMs,signal,
    timeout:{code:'ASSISTANT_WEB_TIMEOUT',message:'网页读取超时，可重试。'},
    unavailable:{code:'ASSISTANT_WEB_UNAVAILABLE',message:'网页暂时无法读取，可重试。'}});
}

async function providerSearch(url,body,{fetchImpl,timeoutMs,signal,headers={}}) {
  return withDeadline(async combined=>{
    const response = await fetchImpl(url,{method:'POST',redirect:'error',
      headers:{'content-type':'application/json',...headers},body:JSON.stringify(body),signal:combined});
    if (!response.ok) throw assistantError('ASSISTANT_SEARCH_UNAVAILABLE','搜索服务暂时无法返回结果。',502);
    const {text,truncated} = await readLimitedText(response,WEB_LIMIT);
    if (truncated) throw assistantError('ASSISTANT_SEARCH_LIMIT','搜索响应超出可读取范围。',502);
    return JSON.parse(text);
  },{timeoutMs,signal,
    timeout:{code:'ASSISTANT_SEARCH_TIMEOUT',message:'搜索请求超时，可重试。'},
    unavailable:{code:'ASSISTANT_SEARCH_UNAVAILABLE',message:'搜索服务暂时无法返回结果。'}});
}

function checkedQuery(input,limit) {
  const query = typeof input.query==='string'?input.query.trim():'';
  if (!query||query.length>limit) throw assistantError('ASSISTANT_BAD_TOOL_INPUT','请提供有效且精简的检索词。',400);
  return query;
}

async function tavily(input,apiKey,options) {
  const query = checkedQuery(input,400);
  const result = await providerSearch('https://api.tavily.com/search',{
    query,search_depth:'basic',max_results:5,include_answer:false,include_raw_content:false,
  },{...options,headers:{authorization:'Bearer '+apiKey}});
  const results = [];
  for (const row of result.results?.slice(0,5)||[]) {
    try {
      const url = httpUrl(row.url);
      const ip = url.hostname.replace(/^\[|\]$/g,'');
      if (isIP(ip) && !publicIp(ip)) continue;
      results.push({title:String(row.title||url.hostname).slice(0,300),url:url.href,
        excerpt:String(row.content||'').slice(0,2000)});
    } catch {}
  }
  return {status:'retrieved_unverified',results,
    sources:results.map(row=>({kind:'web',id:row.url,href:row.url,label:row.title}))};
}

const searchProviders = {tavily};

export function createWebTools(config,{resolve=lookup,open=pinnedRequest,timeoutMs=15_000,fetchImpl=fetch} = {}) {
  return [
    tool('fetch_url','读取公网网页的有限文本内容。',{url:{type:'string'}},['url'],
      (input,_scope,{signal}={})=>fetchPage(input.url,{resolve,open,timeoutMs,signal})),
    tool('web_search','查询网络资料并返回可核对的出处。',{query:{type:'string'}},['query'],
      async (input,_scope,{signal}={})=>{
        const provider = config.searchProvider || 'tavily';
        if (!config.searchApiKey || !Object.hasOwn(searchProviders,provider)) {
          return {mode:'known_urls_only',status:'not_configured',reason:'搜索服务未配置。请配置 ASSISTANT_SEARCH_PROVIDER 与 ASSISTANT_SEARCH_API_KEY，或直接提供网址。'};
        }
        return searchProviders[provider](input,config.searchApiKey,{fetchImpl,timeoutMs,signal});
      }),
    tool('search_theorems','查询可能相关的定理或引理，结果需独立核对。',{query:{type:'string'}},['query'],
      async (input,_scope,{signal}={})=>{
        const query = checkedQuery(input,12_000);
        const endpoint = 'https://leansearch.net/thm/search';
        try {
          const rows = await providerSearch(endpoint,{query,num_results:5,
            task:'Retrieve relevant mathematical theorems, lemmas, and references.'},{fetchImpl,timeoutMs,signal});
          if (!Array.isArray(rows)) throw new Error('Unexpected theorem response');
          const results = rows.slice(0,5).map(row=>({title:String(row.title||'').slice(0,300),
            theorem:String(row.theorem||'').slice(0,1500),arxiv_id:String(row.arxiv_id||'').slice(0,100),
            theorem_id:String(row.theorem_id||'').slice(0,100)}));
          const sources = results.filter(row=>/^[a-z0-9./-]+$/i.test(row.arxiv_id))
            .map(row=>({kind:'theorem',id:row.theorem_id||row.arxiv_id,
              href:'https://arxiv.org/abs/'+row.arxiv_id.split('/').map(encodeURIComponent).join('/'),
              label:row.title||row.arxiv_id}));
          return {status:'retrieved_unverified',results,sources};
        } catch(error) {
          signal?.throwIfAborted();
          return {status:'inconclusive',reason:'定理检索未返回可用结果。',results:[],
            errorCode:error.code||'ASSISTANT_THEOREM_UNAVAILABLE'};
        }
      }),
  ];
}
