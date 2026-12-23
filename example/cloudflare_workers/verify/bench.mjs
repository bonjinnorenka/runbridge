import { Miniflare, convertV4MiniflareOptions as C } from 'miniflare'; import fs from 'node:fs'; import http from 'node:http';
const B=process.argv[2];
const mk=js=>new Miniflare(C(js?{modules:true,script:'export default{async fetch(r){if(r.body)await r.arrayBuffer();return new Response("ok")}}',compatibilityDate:'2026-12-01'}:{modulesRoot:B,modules:[{type:'ESModule',path:B+'/index.js'},{type:'CompiledWasm',path:B+'/index_bg.wasm'}],compatibilityDate:'2026-12-01',kvNamespaces:['KV']}));
const pids=()=>fs.readdirSync('/proc').filter(p=>/^\d+$/.test(p)).filter(p=>{try{return fs.readFileSync(`/proc/${p}/comm`,'utf8').trim()=='workerd'}catch{return false}});
// on-CPU ns of every workerd thread, JIT/GC threads included
const cpu=()=>{let t=0;for(const p of pids())for(const k of fs.readdirSync(`/proc/${p}/task`))try{t+=+fs.readFileSync(`/proc/${p}/task/${k}/schedstat`,'utf8').split(' ')[0]}catch{}return t/1e6};
const agent=new http.Agent({keepAlive:true,maxSockets:1});
const req=(u,o={})=>new Promise((res,rej)=>{const r=http.request(u,{agent,method:o.body?'POST':'GET',headers:o.body?{'content-type':'application/json','content-length':Buffer.byteLength(o.body)}:{}},x=>{let n=0;x.on('data',d=>n+=d.length);x.on('end',()=>res([x.statusCode,n]))});r.on('error',rej);r.end(o.body)});
const sleep=ms=>new Promise(r=>setTimeout(r,ms)); const med=a=>[...a].sort((x,y)=>x-y)[a.length>>1];
const items=n=>JSON.stringify(Array.from({length:n},(_,i)=>({id:i,name:'item number '+i,tags:['alpha','beta'],price:i*1.25})));
const cases=[['hello','/hello?name=a',{},2000],['users','/users/42',{},2000],['json 10KB','/items',{body:items(140)},1000],['json 100KB','/items',{body:items(1400)},300],['json 1MB','/items',{body:items(13500)},40],['cpu n=1000 (1M iter)','/cpu?n=1000',{},200],['cpu n=10000 (10M iter)','/cpu?n=10000',{},40]];
const out={};
for(const js of [true,false]){
  const first=[];
  for(let i=0;i<8;i++){const m=mk(js);await m.ready;const u=(await m.ready).href;await sleep(150);const a=cpu();await req(new URL('/hello',u));await sleep(150);first.push(cpu()-a);await m.dispose();}
  out[js?'js':'wasm']={first:first.map(x=>+x.toFixed(1))};
  const m=mk(js);const u=(await m.ready).href;
  for(const [n,p,o,N] of cases){ if(js&&n.startsWith('cpu'))continue;
    const U=new URL(p,u);const cold=[];let st;for(let i=0;i<5;i++){const a=cpu();st=await req(U,o);cold.push(cpu()-a)}
    for(let i=0;i<N/4;i++)await req(U,o);
    const s=[];for(let k=0;k<5;k++){const a=cpu();for(let i=0;i<N/5;i++)await req(U,o);s.push((cpu()-a)/(N/5))}
    out[js?'js':'wasm'][n]={kb:+((o.body?.length??0)/1024).toFixed(0),status:st[0],med:+med(s).toFixed(3),max:+Math.max(...s).toFixed(3),first5:cold.map(x=>+x.toFixed(2))};}
  await m.dispose();
}
for(const k in out){console.log('==',k);for(const c in out[k])console.log(c,JSON.stringify(out[k][c]))}
