import { Miniflare, convertV4MiniflareOptions as C } from 'miniflare'; import { gunzipSync, gzipSync } from 'node:zlib'; import http from 'node:http';
const B=process.argv[2];
const options={modulesRoot:B,modules:[{type:'ESModule',path:B+'/index.js'},{type:'CompiledWasm',path:B+'/index_bg.wasm'}],compatibilityDate:'2026-12-01',kvNamespaces:['KV']};
const mf=new Miniflare(C(options));
let fail=0; const ok=(n,c,x)=>{console.log(c?'ok  ':'FAIL',n,c?'':x??'');if(!c)fail++};
const f=(p,o)=>mf.dispatchFetch('http://x'+p,o);
let r=await f('/hello?name=%E4%B8%96%E7%95%8C');let t=await r.text();ok('hello+query+state',r.status==200&&t=='"Hello, 世界!"',t);ok('middleware',r.headers.get('x-checked')=='true');ok('security headers',r.headers.get('x-frame-options')=='DENY');
r=await f('/users/42');t=await r.json();ok('path param',t.id=='42',t);ok('multi Set-Cookie',r.headers.getSetCookie().length==2,r.headers.getSetCookie());
r=await f('/empty');ok('204',r.status==204,r.status);await r.text();
r=await f('/nope');ok('404',r.status==404);await r.text();
r=await f('/hello',{method:'POST',body:'x'});ok('405+Allow',r.status==405&&r.headers.get('allow')=='GET',r.status);await r.text();
const items=[{id:1,name:'あ',tags:['x'],price:1.5}];const J=JSON.stringify(items);const h={'content-type':'application/json'};
r=await f('/items',{method:'POST',headers:h,body:J});t=await r.text();ok('json echo',t==J,t);
r=await f('/items',{method:'POST',headers:{...h,'content-encoding':'gzip'},body:gzipSync(J)});t=await r.text();ok('gzip body',t==J,r.status+t);
r=await f('/items',{method:'POST',headers:h,body:'{bad'});ok('bad json 4xx',r.status>=400&&r.status<500,r.status);await r.text();
r=await f('/items',{method:'POST',headers:h,body:'x'.repeat(6<<20)});ok('6MB -> 413',r.status==413,r.status);await r.text();
r=await f('/kv/c');ok('kv 1',(t=await r.json())=='1',t);r=await f('/kv/c');ok('kv 2',(t=await r.json())=='2',t);

r=await f('/not-modified');t=await r.text();ok('304 with body',r.status==304&&t==''&&r.headers.get('etag')=='"v1"',r.status+t);
for(const c of [101,199,600]){
  // panic すると同じ isolate で処理中のリクエストも失敗するため、並行して確認する
  const [k,x]=await Promise.all([f('/kv/s'+c),f('/status/'+c)]);
  t=await x.text();ok(`status ${c} -> 500`,x.status==500&&t=='body',x.status+t);
  t=await k.text();ok(`status ${c} does not break concurrent requests`,k.status==200,k.status+t);
}
for(const c of [200,599]){r=await f('/status/'+c);t=await r.text();ok(`status ${c} is kept`,r.status==c&&t=='body',r.status+t)}

// 以下は fetch の自動展開や自動の Content-Length を避けるため、生の HTTP で送る
const limit=64*1024;
const limited=new Miniflare(C({...options,bindings:{RUNBRIDGE_MAX_BODY_SIZE:String(limit)}}));
const numeric=new Miniflare(C({...options,bindings:{RUNBRIDGE_MAX_BODY_SIZE:limit}}));
const raw=async(m,path,{headers={},body,endless}={})=>{
  const url=new URL(path,await m.ready);
  return new Promise((resolve,reject)=>{
    let sent=0,timer;
    const req=http.request(url,{method:body||endless?'POST':'GET',headers},res=>{
      const chunks=[];res.on('data',c=>chunks.push(c));
      res.on('end',()=>{clearInterval(timer);resolve({status:res.statusCode,headers:res.headers,body:Buffer.concat(chunks),sent});req.destroy()});
    });
    req.on('error',e=>{clearInterval(timer);reject(e)}); // resolve 済みなら無視される
    setTimeout(()=>{clearInterval(timer);resolve({status:'timeout',sent});req.destroy()},8000).unref();
    // Content-Length なしで、応答が返るまで送り続ける
    if(endless)timer=setInterval(()=>{req.write(Buffer.alloc(16*1024,0x20));sent+=16*1024},5);
    else req.end(body);
  });
};
r=await raw(mf,'/precompressed',{headers:{'accept-encoding':'gzip'}});
ok('precompressed body is not compressed twice',r.headers['content-encoding']=='gzip'&&gunzipSync(r.body).toString()=='hello gzip',r.headers['content-encoding']+' '+r.body.length);
const big=JSON.stringify([{id:1,name:'x'.repeat(limit),tags:[],price:1}]);
r=await raw(mf,'/items',{headers:h,body:big});ok('default limit accepts 64KB+',r.status==200,r.status);
r=await raw(limited,'/items',{headers:h,body:big});ok('RUNBRIDGE_MAX_BODY_SIZE (string)',r.status==413,r.status);
r=await raw(numeric,'/items',{headers:h,body:big});ok('RUNBRIDGE_MAX_BODY_SIZE (number)',r.status==413,r.status);
r=await raw(limited,'/items',{headers:{...h,'content-encoding':'gzip'},body:gzipSync(big)});ok('limit applies to decompressed size',r.status==413,r.status);
r=await raw(limited,'/items',{headers:h,body:JSON.stringify(items)});ok('small body under the limit',r.status==200,r.status);
r=await raw(limited,'/items',{headers:h,endless:true});ok('endless chunked body is cut off with 413',r.status==413,JSON.stringify({status:r.status,sent:r.sent}));
await limited.dispose();await numeric.dispose();
await mf.dispose();process.exit(fail?1:0);
