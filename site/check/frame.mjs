// Needs jsdom (npm i jsdom somewhere, then NODE_PATH or a node_modules above this).
// The page a visitor gets, built and run in jsdom. No layout, no CSP, no sandbox here.
import fs from "node:fs"; import path from "node:path"; import vm from "node:vm"; import { JSDOM, VirtualConsole } from "jsdom";
const site=new URL("..",import.meta.url).pathname; const outer=new JSDOM("<!doctype html>"); globalThis.DOMParser=outer.window.DOMParser;
vm.runInThisContext(fs.readFileSync(site+"frame.js","utf8")+"\nglobalThis.F={Site,typeOf,policy}");
const load=(d)=>fs.readdirSync(d,{recursive:true}).filter(f=>fs.statSync(path.join(d,f)).isFile()).map(f=>({path:path.basename(d)+"/"+f,bytes:new Uint8Array(fs.readFileSync(path.join(d,f)))}));
const run=async(html)=>{const log=[];const vc=new VirtualConsole();for(const k of ["log","error","warn","jsdomError"])vc.on(k,(...a)=>log.push(k+": "+a.map(x=>x?.message??x).join(" ").slice(0,200)));
 const d=new JSDOM(html,{runScripts:"dangerously",pretendToBeVisual:true,virtualConsole:vc,url:"about:srcdoc"});await new Promise(r=>setTimeout(r,200));return{d,w:d.window,doc:d.window.document,log}};
{ const s=new F.Site(load(site+"check/pages/hello")); const h=s.show("hello/index.html",false); const {w,doc,log}=await run(h);
 doc.getElementById("tap").click(); doc.getElementById("tap").click();
 console.log("hello:",doc.querySelector("h1").textContent,"| n",doc.getElementById("n").textContent,"| img",doc.images[0].getAttribute("src").slice(0,30),"| links",doc.querySelectorAll("link").length,"| base",doc.baseURI,log);
 const msgs=[]; w.parent.postMessage=(m)=>msgs.push(m); doc.querySelector("a").click(); console.log(msgs); }
{ const dir="/tmp/tricky"; fs.rmSync(dir,{recursive:true,force:true}); fs.mkdirSync(dir+"/css/img",{recursive:true}); fs.mkdirSync(dir+"/js"); fs.mkdirSync(dir+"/docs");
 const w8=(f,t)=>fs.writeFileSync(path.join(dir,f),t);
 w8("css/main.css",'@import "base.css";\nbody{background:url(img/dot.png)}'); w8("css/base.css","h1{color:red}"); fs.copyFileSync(site+"check/pages/hello/logo.png",dir+"/css/img/dot.png");
 w8("js/a.js",'document.title="$& a ran"; const s="<script>alert(1)<\/script>"; window.a=s;'); w8("js/m.js",'import {x} from "./n.js"; window.mod=x;'); w8("js/n.js","export const x=42;"); w8("data.json",'{"v":"a b"}');
 w8("docs/index.html",'<h1>docs</h1>'); w8("a b.html","<p>space</p>");
 w8("index.html",`<!doctype html><html><head><meta http-equiv="refresh" content="0;url=https://evil.example"><base href="https://evil.example/"><link rel="stylesheet" href="css/main.css?v=2"><script defer src="js/a.js"></script><script type="module" src="./js/m.js"></script></head>
<body><h1>T</h1><img src="/css/img/dot.png"><img id="miss" src="nope.png"><iframe src="https://evil.example"></iframe><a id="d" href="docs/">docs</a><a id="s" href="a%20b.html">s</a><a id="o" href="https://example.com/x">o</a><a id="h" href="#t">h</a><div id="t"></div>
<script>try{localStorage.setItem("k",1);window.ls=localStorage.getItem("k")}catch(e){window.ls="ERR "+e}</script></body></html>`);
 const s=new F.Site(load(dir)); const {w,doc,log}=await run(s.show("tricky/index.html",false));
 const msgs=[]; w.parent.postMessage=(m)=>msgs.push(m); for(const i of ["d","s","o","h"]) doc.getElementById(i).click();
 console.log("tricky:",{title:doc.title,a:w.a,ls:w.ls,css:doc.querySelector("style").textContent.replace(/base64,[^"]+/,"base64,…"),frames:doc.querySelectorAll("iframe").length,refresh:[...doc.querySelectorAll("meta[http-equiv]")].map(m=>m.httpEquiv),bases:[...doc.querySelectorAll("base")].map(b=>b.href),map:doc.querySelector("script[type=importmap]")?.textContent.slice(0,80)},msgs,log);
 console.log("find:",s.find("docs/","index.html"),s.find("a%20b.html","index.html"),s.find("../js/a.js","docs/index.html"),s.find("https://example.com","index.html"));
 console.log("png:",s.show("tricky/css/img/dot.png",false).slice(-80)); console.log("json:",s.show("tricky/data.json",false)); }
