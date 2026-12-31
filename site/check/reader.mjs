// The reader against the local network, no browser involved.
//   node site/check/reader.mjs hello.link gallery.link
// Each file holds a link from `sfs share`, for the folders in site/check/pages. The first must be on chain.
import fs from "node:fs"; import vm from "node:vm";
const root=new URL("../../",import.meta.url).pathname, site=root+"site/", RPC=process.env.SFS_RPC??"http://127.0.0.1:8123/rpc", links=process.argv.slice(2);
const src=fs.readFileSync(site+"reader.js","utf8")+"\nglobalThis.X={Core,Reader,networkId,NETWORKS}";
globalThis.location={protocol:"http:"};
vm.runInThisContext(src);
const wasm=fs.readFileSync(root+"target/wasm32-unknown-unknown/web/sfs_web.wasm");
const core=await X.Core.load(wasm);
for (const name of links) {
  const link=fs.readFileSync(name,"utf8").match(/sfs2:\S+/)[0];
  const {network,items}=core.ask({op:"link",text:link});
  const t=Date.now(); const r=await new X.Reader(core,RPC).open(items[0]);
  let same=r.files.every(f=>Buffer.compare(Buffer.from(f.bytes),fs.readFileSync(site+"check/pages/"+f.path))===0);
  console.log(name,network,await X.networkId(X.NETWORKS.local.passphrase),r.on,r.files.length,"files same:",same,{...r,noise:undefined,files:undefined},Date.now()-t+"ms");
  // wrong key
  const bad=structuredClone(items[0]); bad.key=bad.key.replace(/^../,(x)=>x==="00"?"01":"00");
  try{ await new X.Reader(core,RPC).open(bad); console.log("WRONG KEY OPENED") }catch(e){console.log("wrong key:",e.message)}
}
const it=core.ask({op:"link",text:fs.readFileSync(links[0],"utf8").trim()}).items[0];
const go=async(c,i,k)=>{const p=core.ask({op:"parts",contract:c,id:i,key:k});return (await new X.Reader(core,RPC).open(p.items[0])).files.length};
console.log("by parts:",await go(it.contract,it.id,it.key));
for (const a of [["Cxx",it.id,it.key],[it.contract,"12",it.key],[it.contract,"ab".repeat(32),it.key],[it.contract,it.id,"zz"]]) try{ console.log("??",await go(...a)) }catch(e){console.log("bad:",e.message)}
try{ core.ask({op:"link",text:"hello"}) }catch(e){console.log("bad:",e.message)}
