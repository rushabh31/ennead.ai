# Ennead_7 delta inventory (lead-generated, 2026-12-01)

Old reference: docs/design/ennead-reference.html (Ennead_3). New: docs/design/ennead-v7-reference.html (Ennead_7).

## New functions
planNums, planIssues, planText, setPlan, deskQueue, storyStat, storyMarkup, storySet, storySync, teamEdges, teamMarkup, roundPath, drawCrewLinks, crewAfter, askAnswer, askRender, askOpen, askSend, newClick, evidFor, evCard, evidenceMarkup, thoughtsFor, thinkCard, agentPanel, commentaryCard

## Removed functions
briefing

## Modified functions
eventsFor, chartMarkup, laneData, feedMarkup, callCard, ladderMarkup, sideCards, liveMarkup, room, refreshRoom, setHover, render, modelClick, desk, liveClick

## Top-level const lines changed/added (names shown)
ASK_CHIPS, CREW_COLS, EVID, EV_LINK, EV_SECTIONS, EV_TYPE, THOUGHTS, TPOS, agentName, dragHandle, evChips, evForEvent, evForTitle, stopOf, thoughtHTML

## CSS diff
```diff
--- 
+++ 
@@ -227 +227 @@
-.opp.c{grid-template-columns:26px minmax(130px,1.2fr) minmax(0,1.1fr) minmax(110px,1fr) auto auto}.opp.c .o-n1,.opp.c .o-n2,.opp.c .o-valid{display:none}
+.opp.c{grid-template-columns:20px minmax(110px,1fr) minmax(0,1.3fr) minmax(84px,.8fr) auto auto;gap:10px}.opp.c .o-n1,.opp.c .o-n2,.opp.c .o-valid{display:none}
@@ -273 +273 @@
-.zone span{position:absolute;right:8px;top:4px;font-size:9.5px;font-weight:700;letter-spacing:.08em;text-transform:uppercase;white-space:nowrap}
+.zone span{position:absolute;right:96px;top:4px;font-size:9.5px;font-weight:700;letter-spacing:.08em;text-transform:uppercase;white-space:nowrap}
@@ -459,0 +460,108 @@
+/* ---------- decision-first desk, negotiable plan, story, team, ask ---------- */
+.strip{display:flex;flex-wrap:wrap;gap:10px 34px;padding:14px 20px;margin-bottom:20px;align-items:center}
+.strip .stat b{font-size:17px}
+.deskq{display:grid;grid-template-columns:minmax(0,2fr) minmax(280px,1fr);gap:16px;margin-bottom:16px;align-items:start}
+.qhead{display:flex;justify-content:space-between;align-items:flex-end;gap:10px;margin-bottom:12px}
+.qitem{display:grid;grid-template-columns:minmax(0,1fr) minmax(320px,400px);gap:16px;align-items:start}
+.clear{padding:32px 28px}
+.clear h2{font-size:24px;font-weight:600;letter-spacing:-.02em;margin:14px 0 6px}
+.issues{display:grid;gap:6px;margin-top:10px}
+.issue{display:flex;gap:8px;align-items:flex-start;font-size:12.5px;line-height:1.45;color:var(--sub);padding:8px 10px;border-radius:10px;background:var(--well)}
+.issue b{color:var(--text)}
+.issue.block{background:var(--red-bg);color:var(--red-t)}.issue.block b{color:var(--red-t)}
+.draghint{display:flex;gap:8px;align-items:center;justify-content:space-between;flex-wrap:wrap;font-size:12px;color:var(--dim);margin-top:10px}
+.drag{position:absolute;right:6px;transform:translateY(-50%);z-index:7;display:inline-flex;align-items:center;gap:5px;height:26px;padding:0 10px 0 7px;border-radius:999px;font-size:11px;font-weight:600;cursor:ns-resize;touch-action:none;user-select:none;background:var(--pop);border:1.5px solid var(--line2);box-shadow:0 2px 8px rgba(0,0,0,.18)}
+.drag.stop{border-color:var(--red);color:var(--red-t)}.drag.t2{border-color:var(--green);color:var(--green-t)}
+.drag:hover,.drag.dragging{box-shadow:0 0 0 5px var(--accent-soft),0 2px 8px rgba(0,0,0,.18)}
+.story{display:grid;grid-template-columns:minmax(0,1.3fr) minmax(320px,1fr);gap:24px;align-items:start}
+.storypin{position:sticky;top:78px}
+.storypin .tvchart{height:430px}
+.storystat{display:flex;gap:6px 20px;flex-wrap:wrap;padding:13px 18px;border-bottom:1px solid var(--line);font-size:13px;color:var(--sub)}
+.storystat b{color:var(--text);font-weight:600}
+.chap{margin:28px 0 10px;font-size:11px;letter-spacing:.12em;text-transform:uppercase;color:var(--dim);font-weight:600;display:flex;gap:10px;align-items:center}
+.chap::after{content:"";flex:1;border-top:1px solid var(--line)}
+.storysteps>.chap:first-child{margin-top:4px}
+.sstep{display:grid;grid-template-columns:auto minmax(0,1fr);gap:14px;width:100%;text-align:left;padding:18px;margin-bottom:8px;border-radius:16px;border:1px solid transparent;opacity:.42;transition:opacity .2s,background .2s,border-color .2s}
+.sstep:hover{opacity:.8}
+.sstep.on{opacity:1;background:var(--card);border-color:var(--line);box-shadow:var(--shadow)}
+.sstep h4{margin:5px 0 4px;font-size:17px;font-weight:600;letter-spacing:-.01em}
+.sstep p{margin:0;font-size:14.5px;line-height:1.55;color:var(--text2)}
+.sstep .fact{margin-top:8px;font-size:12.5px;color:var(--dim)}
+.team{position:relative;height:440px;margin:14px 34px 6px}
+.team>svg{position:absolute;inset:0;width:100%;height:100%;overflow:visible}
+.team>svg line{stroke:rgba(var(--ink),.2);stroke-width:1.5;vector-effect:non-scaling-stroke}
+.team>svg line.tension{stroke:var(--amber);stroke-dasharray:5 4;stroke-width:2}
+.team>svg line.new{stroke:var(--accent);stroke-width:2.5}
+.team>svg line.sel{stroke:var(--accent);stroke-width:2}
+.team>svg line.tension.sel{stroke:var(--amber);stroke-width:3}
+.tnode{position:absolute;transform:translate(-50%,-50%);display:flex;flex-direction:column;align-items:center;gap:5px;padding:4px;border-radius:12px;font-size:11.5px;font-weight:600;color:var(--sub);z-index:2;white-space:nowrap}
+.tnode span.lbl{background:var(--surface);padding:0 5px;border-radius:6px}
+.tnode.off{opacity:.35}
+.tnode .ag{background:color-mix(in srgb,var(--c) 14%,var(--surface))}
+.tnode.sel{color:var(--text)}.tnode.sel .ag{box-shadow:0 0 0 4px var(--accent-soft),inset 0 0 0 1.5px var(--c)}
+.tnode .ag.act{animation:pulse 1.2s ease-in-out infinite}
+.hand{display:grid;grid-template-columns:44px auto minmax(0,1fr);gap:10px;align-items:start;width:100%;text-align:left;padding:11px 18px;border-top:1px solid var(--line);font-size:13.5px}
+.hand:hover{background:rgba(var(--ink),.03)}
+.askthread{display:grid;gap:14px;max-height:48vh;overflow:auto;margin-bottom:12px}
+.askq{justify-self:end;max-width:85%;padding:9px 13px;border-radius:14px 14px 4px 14px;background:var(--accent);color:var(--accent-ink);font-size:14px}
+.aska{display:grid;grid-template-columns:auto minmax(0,1fr);gap:10px}
+.aska .who{font-size:12px;font-weight:600;margin-bottom:4px}
+.aska .body{padding:11px 13px;border-radius:4px 14px 14px 14px;background:var(--well);font-size:14px;line-height:1.5}
+.aska .body p{margin:0 0 6px}
+.chips{display:flex;gap:6px;flex-wrap:wrap;margin-bottom:10px}
+.chipbtn{min-height:32px;padding:0 11px;border-radius:999px;border:1px solid var(--line2);font-size:12.5px;color:var(--sub)}
+.chipbtn:hover{color:var(--text);border-color:var(--accent-line)}
+.askform{display:flex;gap:8px}
+.askform input{flex:1;min-width:0;min-height:44px;border-radius:12px;border:1px solid var(--line2);background:var(--well);padding:0 13px;font-size:15px}
+@media (max-width:1100px){.deskq,.qitem,.story{grid-template-columns:minmax(0,1fr)}.storypin{top:62px;z-index:8}.storypin .tvchart{height:250px}.storypin .pad{display:none}}
+@media (max-width:760px){.team{height:400px;margin:14px 26px 6px}.tnode{font-size:10px}.tnode .ag.lg{width:30px;height:30px}.storypin{top:54px}}
+
+.evsec{margin-bottom:22px}
+.evhead{display:flex;justify-content:space-between;align-items:flex-end;gap:12px;margin:0 2px 10px}
+.evhead h2{margin:0;font-size:16px;font-weight:600;letter-spacing:-.01em}
+.evhead p{margin:2px 0 0;font-size:13px;color:var(--sub)}
+.evgrid{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,320px),1fr));gap:12px}
+.ev{padding:14px 16px;border:1px solid var(--line);border-radius:14px;background:var(--card);box-shadow:var(--shadow);min-width:0}
+.fdetail .ev,.roomside .ev{box-shadow:none;background:var(--well)}
+.ev h4{margin:10px 0 6px;font-size:14.5px;font-weight:600;line-height:1.35}
+.ev p{margin:0 0 10px;font-size:13px;line-height:1.55;color:var(--text2)}
+.ev dl{margin:0 0 10px;display:grid;grid-template-columns:minmax(0,auto) minmax(0,1fr);gap:4px 14px;font-size:12.5px}
+.ev dt{color:var(--dim)}.ev dd{margin:0;text-align:right;font-weight:500;overflow-wrap:anywhere}
+.evsrc{font-size:11.5px;color:var(--dim);border-top:1px solid var(--line);padding-top:8px}
+.thought{display:grid;grid-template-columns:auto minmax(0,1fr);gap:11px;padding:11px 0;border-bottom:1px solid var(--line);font-size:13px;text-align:left;width:100%}
+.thought:last-child{border-bottom:0}
+.thought p{margin:3px 0 0;font-size:13.5px;line-height:1.5;color:var(--text2)}
+.tbtn:hover{background:rgba(var(--ink),.03)}
+
+.cscroll{overflow-x:auto}
+.cflow{position:relative;display:grid;grid-template-columns:repeat(5,minmax(0,1fr));gap:0 60px;min-width:1080px;padding:18px 22px 34px}
+.clinks{position:absolute;left:0;top:0;pointer-events:none;overflow:visible}
+#cchips{position:absolute;inset:0;pointer-events:none;z-index:3}
+.ccol{display:flex;flex-direction:column;gap:12px;min-width:0;position:relative;z-index:2}
+.cstage{display:flex;align-items:center;gap:8px;font-size:11px;font-weight:600;letter-spacing:.08em;text-transform:uppercase;color:var(--dim)}
+.cstage span{display:grid;place-items:center;width:18px;height:18px;border-radius:50%;background:rgba(var(--ink),.08);color:var(--sub);font-size:10.5px;letter-spacing:0}
+.cstack{flex:1;display:flex;flex-direction:column;justify-content:center;gap:12px}
+.cnode{display:flex;flex-direction:column;gap:8px;width:100%;text-align:left;padding:12px 13px;border-radius:14px;border:1px solid var(--line2);background:var(--surface);transition:border-color .15s,box-shadow .15s,opacity .15s}
+.cnode:hover{border-color:var(--c)}
+.cnode.off{opacity:.5;border-style:dashed;background:transparent}
+.cnode.busy{border-color:var(--c);box-shadow:0 0 0 3px color-mix(in srgb,var(--c) 16%,transparent)}
+.cnode.sel{border-color:var(--accent);box-shadow:0 0 0 3px var(--accent-soft)}
+.chead{display:flex;align-items:center;gap:9px;min-width:0}
+.chead b{font-size:13.5px;font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
+.cname{display:flex;flex-direction:column;min-width:0;line-height:1.3}
+.cst{display:inline-flex;align-items:center;gap:5px;font-size:11px;font-weight:500;color:var(--dim);white-space:nowrap}
+.cst i{width:6px;height:6px;border-radius:50%;background:rgba(var(--ink),.25)}
+.cnode.busy .cst{color:var(--c)}.cnode.busy .cst i{background:var(--c);animation:pulse 1.2s ease-in-out infinite}
+.csay{font-size:12.5px;line-height:1.45;color:var(--sub);display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow:hidden}
+.cl{fill:none;stroke:rgba(var(--ink),.24);stroke-width:1.5;stroke-linejoin:round}
+.cl.new{stroke:var(--accent);stroke-width:2}
+.cl.tension{stroke:var(--amber);stroke-width:1.75;stroke-dasharray:4 4}
+.cl.sel{stroke-width:2.2}.cl.sel:not(.tension):not(.new){stroke:rgba(var(--ink),.55)}
+.cl.dim{opacity:.12}
+.cmk-n{fill:rgba(var(--ink),.35)}.cmk-new{fill:var(--accent)}.cmk-t{fill:var(--amber)}
+.cdot{fill:var(--accent)}
+.cchip{position:absolute;transform:translate(-50%,-50%);display:grid;place-items:center;width:20px;height:20px;border-radius:50%;font-size:12px;font-weight:700;line-height:1;background:var(--accent);color:var(--accent-ink);box-shadow:0 0 0 3px var(--surface)}
+.cchip.t{background:var(--amber);color:#1F1400}
+.crewbot{display:grid;grid-template-columns:minmax(0,1.5fr) minmax(320px,1fr);gap:16px;align-items:start}
+@media (max-width:1100px){.crewbot{grid-template-columns:minmax(0,1fr)}}
+
```

## Modified function diffs

### eventsFor
```diff
--- 
+++ 
@@ -9 +9 @@
-  if(!r.auto&&r.answer)ask.push(mkEv(10,-2,'Answered',r.answer==='approve'?'Approved the '+EW()+' order.':'Declined the proposal.','q'));
+  if(!r.auto&&r.answer)ask.push(mkEv(10,-2,'Answered',r.answer==='approve'?'You approved':'You declined',r.answer==='approve'?'The '+EW()+' order was released to the gateway.':'Nothing was sent.','q'));
@@ -16 +16 @@
-    post.push(mkEv(b,-2,'Answered','Flatten requested'+(r.flat.cancel?'. Cancel the '+r.flat.cancel+' working shares and sell everything.':'. Sell everything at market.'),'exit'));
+    post.push(mkEv(b,-2,'Answered','You flattened',r.flat.cancel?'Cancel the '+r.flat.cancel+' working shares and sell everything at market.':'Sell everything at market.','exit'));
@@ -20 +20 @@
-   out=r.cancelled?[...pre,...ask,post.find(e=>e.title==='Entry submitted'),mkEv(11,-2,'Answered','Cancelled the working order.','entry'),mkEv(11,-1,'Gate','Order cancelled','The unfilled limit order was cancelled. No shares were bought.','entry')]:[...pre,...ask,...post];
+   out=r.cancelled?[...pre,...ask,post.find(e=>e.title==='Entry submitted'),mkEv(11,-2,'Answered','You cancelled','The working order was pulled before any fill.','entry'),mkEv(11,-1,'Gate','Order cancelled','The unfilled limit order was cancelled. No shares were bought.','entry')]:[...pre,...ask,...post];
@@ -23 +23 @@
- return out.map((e,i)=>({...e,title:envText(e.title),detail:envText(e.detail),id:e.bar*100+i}));
+ return out.map((e,i)=>({...e,title:planText(r,envText(e.title)),detail:planText(r,envText(e.detail)),id:e.bar*100+i}));
```

### chartMarkup
```diff
--- 
+++ 
@@ -6,0 +7 @@
+ const ST=stopOf(r),T2=t2Of(r),PN=planNums(r);
@@ -18 +19 @@
-  z(s,end,51.10,50.75,'z-rew2',exitEv?'':'Target 2 · +$16.05','plan');
+  z(s,end,T2,50.75,'z-rew2',exitEv?'':'Target 2 · +'+money(PN.r2),'plan');
@@ -21,4 +22,4 @@
-  z(s,v2?xp(20):end,50.00,49.50,'z-risk',v2||exitEv?'':'Risk · −$24.80','plan');
-  ln(s,end,51.10,'ln-target','plan');ln(s,t1?xp(20):end,50.75,'ln-target','plan');ln(s,v2?xp(20):end,49.50,'ln-stop','plan');
-  if(v2){z(xp(20),end,50.75,50.60,'z-risk','','v2');z(xp(20),end,50.60,50.03,'z-lock',exitEv?'':'Locked in · +$8.55','v2');ln(xp(20),end,49.50,'ln-ghost','v2');ln(xp(20),end,50.60,'ln-stop','v2');g+='<i class="ldr ov k-v2" style="left:'+pc(xp(20))+';top:'+pc(yp(50.60))+';height:'+pc(yp(49.50)-yp(50.60))+';border-left:1px dashed rgba(240,107,107,.55)"></i>';mk(end,'calc('+pc(yp(49.50))+' + 5px)','translateX(-100%)','plain mk-ghost','old stop 49.50','v2',true)}
-  mk(s,'calc('+pc(yp(49.50))+' + 5px)','translateX(0)','plain mk-v1','Plan v1 · 10:10','plan',true);
+  z(s,v2?xp(20):end,50.00,ST,'z-risk',v2||exitEv?'':'Risk · −'+money(PN.loss),'plan');
+  ln(s,end,T2,'ln-target','plan');ln(s,t1?xp(20):end,50.75,'ln-target','plan');ln(s,v2?xp(20):end,ST,'ln-stop','plan');
+  if(v2){z(xp(20),end,50.75,50.60,'z-risk','','v2');z(xp(20),end,50.60,50.03,'z-lock',exitEv?'':'Locked in · +$8.55','v2');ln(xp(20),end,ST,'ln-ghost','v2');ln(xp(20),end,50.60,'ln-stop','v2');g+='<i class="ldr ov k-v2" style="left:'+pc(xp(20))+';top:'+pc(yp(50.60))+';height:'+pc(yp(ST)-yp(50.60))+';border-left:1px dashed rgba(240,107,107,.55)"></i>';mk(end,'calc('+pc(yp(ST))+' + 5px)','translateX(-100%)','plain mk-ghost','old stop '+ST.toFixed(2),'v2',true)}
+  mk(s,'calc('+pc(yp(ST))+' + 5px)','translateX(0)','plain mk-v1','Plan v1 · 10:10','plan',true);
@@ -26,2 +27,3 @@
-  tags.push([51.10,'T2 51.10','var(--green-bg)','var(--green-t)'],[50.75,'T1 50.75','var(--green-bg)','var(--green-t)']);
-  if(!exitEv)tags.push([v2?50.60:49.50,'STOP '+(v2?'50.60':'49.50'),'var(--red)','#fff']);
+  tags.push([T2,'T2 '+T2.toFixed(2),'var(--green-bg)','var(--green-t)'],[50.75,'T1 50.75','var(--green-bg)','var(--green-t)']);
+  if(isPending(r)&&!chartStatic&&tape.view==null&&tape.mode==='live')g+=dragHandle('stop',ST)+dragHandle('t2',T2);
+  if(!exitEv)tags.push([v2?50.60:ST,'STOP '+(v2?'50.60':ST.toFixed(2)),'var(--red)','#fff']);
@@ -43 +45 @@
- for(let i=0;i<=last;i++)g+='<button type="button" class="hit" data-do="candle" data-arg="'+i+'" data-hbar="'+i+'" style="left:'+pc(i/N*100)+'" aria-label="Candle '+clockAt(i)+' ET, close '+money(bars[i].close)+'. Show its commentary"></button>';
+ if(!chartStatic)for(let i=0;i<=last;i++)g+='<button type="button" class="hit" data-do="candle" data-arg="'+i+'" data-hbar="'+i+'" style="left:'+pc(i/N*100)+'" aria-label="Candle '+clockAt(i)+' ET, close '+money(bars[i].close)+'. Show its commentary"></button>';
```

### laneData
```diff
--- 
+++ 
@@ -9,0 +10 @@
+ if(r.status==='Abstained')lanes.forEach(l=>{if(l.role!==2)l.segs=l.segs.filter(s=>s[0]<6)});
```

### feedMarkup
```diff
--- 
+++ 
@@ -7 +7 @@
-  (open?'<div class="fdetail"><div class="kv">'+(prof?'<div><small>Model</small><b>'+esc(prof.model)+'</b></div><div><small>Profile revision</small><b>v'+prof.rev+'</b></div><div><small>Tokens in / out</small><b>'+roleTokens[e.role]+'</b></div><div><small>Attributed cost</small><b>'+money(roleCost[e.role])+'</b></div>':'<div><small>Source</small><b>'+(e.role===-1?'Local broker simulator':'Your action in this workspace')+'</b></div>')+'<div><small>Evidence</small><b>E-'+(14+Math.max(0,e.role))+'</b></div><div><small>Event ID</small><b>'+esc(r.id)+'-'+e.id+'</b></div></div><details><summary>Developer event</summary><pre>'+esc(JSON.stringify({schema_version:1,run_id:r.id,seq:e.id,type:e.kind.toLowerCase(),actor:actor(e),minute_et:clockAt(e.bar),environment:EW(),summary:e.detail,shares:e.qty||0,price:e.price||null,source:'synthetic'},null,2))+'</pre></details></div>':'')}).join('');
+  (open?'<div class="fdetail"><div class="kv">'+(prof?'<div><small>Model</small><b>'+esc(prof.model)+'</b></div><div><small>Profile revision</small><b>v'+prof.rev+'</b></div><div><small>Tokens in / out</small><b>'+roleTokens[e.role]+'</b></div><div><small>Attributed cost</small><b>'+money(roleCost[e.role])+'</b></div>':'<div><small>Source</small><b>'+(e.role===-1?'Local broker simulator':'Your action in this workspace')+'</b></div>')+'<div><small>Event ID</small><b>'+esc(r.id)+'-'+e.id+'</b></div></div>'+evForEvent(r,e)+'<details><summary>Developer event</summary><pre>'+esc(JSON.stringify({schema_version:1,run_id:r.id,seq:e.id,type:e.kind.toLowerCase(),actor:actor(e),minute_et:clockAt(e.bar),environment:EW(),summary:e.detail,shares:e.qty||0,price:e.price||null,source:'synthetic'},null,2))+'</pre></details></div>':'')}).join('');
```

### callCard
```diff
--- 
+++ 
@@ -4 +4 @@
- if(isPending(r)){const fail=gates(m),votes=['var(--green)','var(--green)','var(--green)','var(--green)','var(--green)','var(--amber)','var(--green)','rgba(var(--ink),.3)','rgba(var(--ink),.3)'];
+ if(isPending(r)){const PN=planNums(r),iss=planIssues(r),fail=gates(m)||(iss.find(x=>x.block)?.text||''),votes=['var(--green)','var(--green)','var(--green)','var(--green)','var(--green)','var(--amber)','var(--green)','rgba(var(--ink),.3)','rgba(var(--ink),.3)'];
@@ -6,4 +6,6 @@
-  '<div class="quad"><div><small>Cash to reserve</small><b>$2,003.00</b></div><div><small>Stop trigger</small><b>$49.50</b></div><div><small>Planned loss</small><b class="neg">−$24.80</b><em>your limit '+money(m?.loss||0)+'</em></div><div><small>If it gaps to $48.90</small><b class="neg">−$46.60</b><em>your limit '+money(m?.stress||0)+'</em></div></div>'+
-  '<div class="eyebrow">Risk against reward</div><div class="rr" role="img" aria-label="Planned loss 24 dollars 80 against 34 dollars 5 if both targets fill"><i style="flex:24.8;background:var(--red)"></i><i style="flex:18;background:var(--green)"></i><i style="flex:16.05;background:var(--green);opacity:.6"></i></div><div class="row" style="padding:0;border:0;font-size:12px"><span class="neg mono">−$24.80</span><span class="pos mono">+$18.00 at T1 · +$16.05 at T2</span></div>'+
-  '<div class="eyebrow" style="margin-top:14px">Where the crew stands</div><div class="votes">'+roles.map((n,i)=>'<span title="'+esc(n)+'" style="--v:'+votes[i]+';display:inline-flex">'+aglyph(i)+'</span>').join('')+'</div><div class="dim" style="font-size:12.5px"><b class="pos">6 support</b> · <b style="color:var(--amber-t)">1 dissent</b> (Challenger, medium: a stop can fill below its trigger) · 2 on standby</div>'+
-  (fail?'<div style="margin-top:12px">'+notice(esc(fail),'bad')+'</div>':'')+
+  '<div class="quad"><div><small>Cash to reserve</small><b>$2,003.00</b></div><div><small>Stop trigger</small><b>'+money(PN.s)+'</b>'+(r.plan?'<em>crew proposed $49.50</em>':'')+'</div><div><small>Planned loss</small><b class="neg">−'+money(PN.loss)+'</b><em>your limit '+money(m?.loss||0)+'</em></div><div><small>If it gaps to '+money(PN.gapPx)+'</small><b class="neg">−'+money(PN.gap)+'</b><em>your limit '+money(m?.stress||0)+'</em></div></div>'+
+  '<div class="eyebrow">Risk against reward · '+(PN.r1+PN.r2>PN.loss?((PN.r1+PN.r2)/PN.loss).toFixed(1)+' to 1':'under 1 to 1')+'</div><div class="rr" role="img" aria-label="Planned loss '+money(PN.loss)+' against '+money(PN.r1+PN.r2)+' if both targets fill"><i style="flex:'+PN.loss+';background:var(--red)"></i><i style="flex:'+PN.r1+';background:var(--green)"></i><i style="flex:'+PN.r2+';background:var(--green);opacity:.6"></i></div><div class="row" style="padding:0;border:0;font-size:12px"><span class="neg mono">−'+money(PN.loss)+'</span><span class="pos mono">+$18.00 at T1 · +'+money(PN.r2)+' at T2</span></div>'+
+  '<div class="eyebrow" style="margin-top:14px">Where the crew stands</div><div class="votes">'+(iss.forEach(x=>{votes[x.role]=x.block?'var(--red)':'var(--amber)'}),'')+roles.map((n,i)=>'<span title="'+esc(n)+'" style="--v:'+votes[i]+';display:inline-flex">'+aglyph(i)+'</span>').join('')+'</div><div class="dim" style="font-size:12.5px"><b class="pos">'+votes.filter(v=>v==='var(--green)').length+' support</b> · <b style="color:var(--amber-t)">'+votes.filter(v=>v==='var(--amber)'||v==='var(--red)').length+' object</b> · 2 on standby</div>'+
+  '<div class="issues"><div class="issue">'+aglyph(5,'xs')+'<span><b>Challenger:</b> a stop can fill below its trigger. Sized so the gap case stays inside your limit.</span></div>'+iss.map(x=>'<div class="issue '+(x.block?'block':'')+'">'+aglyph(x.role,'xs')+'<span><b>'+roles[x.role]+':</b> '+esc(x.text)+'</span></div>').join('')+'</div>'+
+  '<div class="draghint">'+(r.plan?'<span>You changed the crew’s plan.</span><button type="button" class="btn sm ghost" data-do="planReset">Reset to the crew’s plan</button>':'<span>Negotiate it: drag the <b>Stop</b> or <b>Target 2</b> handle on the chart and watch these numbers and the crew’s view update.</span>')+'</div>'+
+  (fail&&!iss.find(x=>x.block)?'<div style="margin-top:12px">'+notice(esc(fail),'bad')+'</div>':'')+
```

### ladderMarkup
```diff
--- 
+++ 
@@ -4 +4 @@
- const entry=f.full?50.03:50.05,stop=f.v2?50.60:49.50,last=bars[Math.min(sh,23)].close;
+ const PN=planNums(r),entry=f.full?50.03:50.05,stop=f.v2?50.60:PN.s,last=bars[Math.min(sh,23)].close;
@@ -6,2 +6,2 @@
- return '<div class="ladder" role="img" aria-label="Price ladder: target 2 at 51.10, target 1 at 50.75, entry near '+entry.toFixed(2)+', stop at '+stop.toFixed(2)+', last price '+last.toFixed(2)+'"><i class="spine" style="top:'+ly(51.10)+';bottom:calc(100% - '+ly(entry)+');background:var(--green)"></i>'+(stop<entry?'<i class="spine" style="top:'+ly(entry)+';bottom:calc(100% - '+ly(stop)+');background:var(--red)"></i>':'')+
- rung(51.10,'Target 2 · sell 15','51.10 · +$16.05','var(--green-t)')+rung(50.75,'Target 1 · sell 25'+(f.t1?' ✓':''),'50.75 · +$18.00','var(--green-t)')+(f.v2?rung(50.60,'Stop · raised','50.60 · +$8.55','var(--red)'):'')+rung(entry,f.full?'Entry · 40 filled':'Entry · up to 40',(f.full?'avg ':'≤ ')+entry.toFixed(2),'var(--blue)')+rung(49.50,f.v2?'Old stop':'Stop · sell all',f.v2?'49.50':'49.50 · −$24.80','var(--red-t)',f.v2?'ghost':'')+
+ return '<div class="ladder" role="img" aria-label="Price ladder: target 2 at '+PN.t2.toFixed(2)+', target 1 at 50.75, entry near '+entry.toFixed(2)+', stop at '+stop.toFixed(2)+', last price '+last.toFixed(2)+'"><i class="spine" style="top:'+ly(PN.t2)+';bottom:calc(100% - '+ly(entry)+');background:var(--green)"></i>'+(stop<entry?'<i class="spine" style="top:'+ly(entry)+';bottom:calc(100% - '+ly(stop)+');background:var(--red)"></i>':'')+
+ rung(PN.t2,'Target 2 · sell 15',PN.t2.toFixed(2)+' · +'+money(PN.r2),'var(--green-t)')+rung(50.75,'Target 1 · sell 25'+(f.t1?' ✓':''),'50.75 · +$18.00','var(--green-t)')+(f.v2?rung(50.60,'Stop · raised','50.60 · +$8.55','var(--red)'):'')+rung(entry,f.full?'Entry · 40 filled':'Entry · up to 40',(f.full?'avg ':'≤ ')+entry.toFixed(2),'var(--blue)')+rung(PN.s,f.v2?'Old stop':'Stop · sell all',f.v2?PN.s.toFixed(2):PN.s.toFixed(2)+' · −'+money(PN.loss),'var(--red-t)',f.v2?'ghost':'')+
```

### sideCards
```diff
--- 
+++ 
@@ -8 +8 @@
- else plan=(v2?'<div style="font-size:12.5px;color:var(--blue-t);background:var(--blue-bg);border-radius:10px;padding:8px 11px;margin-bottom:6px">Revised 10:20 · stop raised to 50.60 so the last 15 shares cannot lose money.</div>':'')+ladderMarkup(r,sh,{v2,t1,full})+'<div class="eyebrow" style="margin:12px 0 4px">The thesis ends if</div><ul class="plist"><li>A one-minute close is below '+(v2?'50.60':'49.50')+'</li><li>The issuer corrects or withdraws the release</li><li>The spread widens past 15 bp</li><li>It is still open at 10:30</li></ul>'+(closed?'<div class="pill mint" style="margin-top:10px">'+icon('check')+'Plan complete</div>':'');
+ else plan=(v2?'<div style="font-size:12.5px;color:var(--blue-t);background:var(--blue-bg);border-radius:10px;padding:8px 11px;margin-bottom:6px">Revised 10:20 · stop raised to 50.60 so the last 15 shares cannot lose money.</div>':'')+ladderMarkup(r,sh,{v2,t1,full})+'<div class="eyebrow" style="margin:12px 0 4px">The thesis ends if</div><ul class="plist"><li>A one-minute close is below '+(v2?'50.60':stopOf(r).toFixed(2))+'</li><li>The issuer corrects or withdraws the release</li><li>The spread widens past 15 bp</li><li>It is still open at 10:30</li></ul>'+(closed?'<div class="pill mint" style="margin-top:10px">'+icon('check')+'Plan complete</div>':'');
@@ -13 +13 @@
- const dis=ds.length?ds.map((d,i)=>'<div style="'+(i<ds.length-1?'padding-bottom:12px;margin-bottom:12px;border-bottom:1px solid var(--line)':'')+'"><div class="actions"><span class="sev" style="background:'+d[1]+';color:'+d[2]+'">'+d[0]+'</span><span class="mono dim" style="font-size:11px">'+d[3]+' · on '+d[4]+'</span></div><p style="margin:6px 0 4px;font-size:13px;line-height:1.5">'+d[5]+'</p><p class="muted" style="margin:0;font-size:12px">Answer: '+d[6]+'</p></div>').join(''):'<p class="muted" style="font-size:13px;margin:0">No objections yet.</p>';
+ const dis=ds.length?ds.map((d,i)=>'<div style="'+(i<ds.length-1?'padding-bottom:12px;margin-bottom:12px;border-bottom:1px solid var(--line)':'')+'"><div class="actions"><span class="sev" style="background:'+d[1]+';color:'+d[2]+'">'+d[0]+'</span><span class="mono dim" style="font-size:11px">'+d[3]+' · on '+d[4]+'</span></div><p style="margin:6px 0 4px;font-size:13px;line-height:1.5">'+planText(r,d[5])+'</p><p class="muted" style="margin:0;font-size:12px">Answer: '+planText(r,d[6])+'</p></div>').join(''):'<p class="muted" style="font-size:13px;margin:0">No objections yet.</p>';
@@ -15 +15 @@
- return callCard(r,sh)+card(hd(6,'Trade plan'),'<div class="pad">'+plan+'</div>',sh>=10&&!gate&&!declined?pill(v2?'v2':'v1','info'):'')+card(hd(4,'Why this strategy'),'<div class="pad">'+strat+'</div>','',sh>=8&&!gate?'Chosen 10:08 ET':'')+card(hd(5,'Challenger’s dissent'),'<div class="pad">'+dis+'</div>');
+ return callCard(r,sh)+thinkCard(r,sh)+card(hd(6,'Trade plan'),'<div class="pad">'+plan+'</div>',sh>=10&&!gate&&!declined?pill(v2?'v2':'v1','info'):'')+card(hd(4,'Why this strategy'),'<div class="pad">'+strat+'</div>','',sh>=8&&!gate?'Chosen 10:08 ET':'')+card(hd(5,'Challenger’s dissent'),'<div class="pad">'+dis+'</div>');
```

### liveMarkup
```diff
--- 
+++ 
@@ -14 +14 @@
- return '<section class="card runhead" aria-label="Run summary"><div class="inst">'+badge('KI',0)+'<div><div style="display:flex;align-items:baseline;gap:12px;flex-wrap:wrap"><span class="tick">KITE</span><span class="px">'+bars[last].close.toFixed(2)+'</span><span class="chg '+(chg>=0?'pos':'neg')+'">'+(chg>=0?'▲ +':'▼ −')+Math.abs(chg).toFixed(2)+' ('+(chg/bars[0].open*100).toFixed(2)+'%)</span>'+status+'</div><small>'+esc(r.id)+' · Event continuation v3 · '+esc(m?.name||'')+' · '+(r.auto?'automatic execution':'you review each order')+' · '+(isLive()?'simulated live broker':'paper simulator')+'</small></div></div><div class="grow"></div>'+
+ const RH='<section class="card runhead" aria-label="Run summary"><div class="inst">'+badge('KI',0)+'<div><div style="display:flex;align-items:baseline;gap:12px;flex-wrap:wrap"><span class="tick">KITE</span><span class="px">'+bars[last].close.toFixed(2)+'</span><span class="chg '+(chg>=0?'pos':'neg')+'">'+(chg>=0?'▲ +':'▼ −')+Math.abs(chg).toFixed(2)+' ('+(chg/bars[0].open*100).toFixed(2)+'%)</span>'+status+'</div><small>'+esc(r.id)+' · Event continuation v3 · '+esc(m?.name||'')+' · '+(r.auto?'automatic execution':'you review each order')+' · '+(isLive()?'simulated live broker':'paper simulator')+'</small></div></div><div class="grow"></div>'+
@@ -16,2 +16,5 @@
- '<button type="button" class="btn danger" data-do="flatten" data-arg="'+esc(r.id)+'" '+(canFlat?'':'disabled')+'>Flatten position</button></section>'+
- '<div class="roomgrid"><div class="stack">'+
+ '<button type="button" class="btn danger" data-do="flatten" data-arg="'+esc(r.id)+'" '+(canFlat?'':'disabled')+'>Flatten position</button></section>';
+ if(roomView==='story')return RH+storyMarkup(r,known);
+ if(roomView==='team')return RH+teamMarkup(r,sh,known);
+ if(roomView==='evidence')return RH+evidenceMarkup(r,sh,known);
+ return RH+'<div class="roomgrid"><div class="stack">'+
```

### room
```diff
--- 
+++ 
@@ -2 +2 @@
-function room(){const r=currentRun();return '<div class="roomtop"><label class="dim" style="font-size:13px;display:flex;align-items:center;gap:8px">Run '+select('activeRun',S.runs.map(x=>[x.id,x.id+' · '+x.status]),r.id)+'</label><span class="grow"></span>'+btn('New research run','newRun','primary')+'</div><div id="roomLive">'+liveMarkup(r)+'</div>'+agentTable(r)}
+function room(){const r=currentRun();return '<div class="roomtop"><label class="dim" style="font-size:13px;display:flex;align-items:center;gap:8px">Run '+select('activeRun',S.runs.map(x=>[x.id,x.id+' · '+x.status]),r.id)+'</label><div class="seg" role="group" aria-label="View">'+[['live','Live'],['story','Story'],['team','Crew'],['evidence','Evidence']].map(v=>'<button type="button" data-do="roomView" data-arg="'+v[0]+'" aria-pressed="'+(roomView===v[0])+'">'+v[1]+'</button>').join('')+'</div><span class="grow"></span>'+btn('New research run','newRun','primary')+'</div><div id="roomLive">'+liveMarkup(r)+'</div>'+agentTable(r)}
```

### refreshRoom
```diff
--- 
+++ 
@@ -2 +2 @@
-function refreshRoom(){const w=$('#roomLive');if(!w)return;const a=document.activeElement,id=a?.id,sc=$('#feedList')?.scrollTop||0;w.innerHTML=liveMarkup(currentRun());const fl=$('#feedList');if(fl)fl.scrollTop=sc;if(id){const t=document.getElementById(id);if(t&&!t.disabled)t.focus({preventScroll:true})}const sel=document.querySelector('[name=activeRun]'),r=currentRun();if(sel?.selectedOptions[0])sel.selectedOptions[0].textContent=r.id+' · '+r.status}
+function refreshRoom(){const w=$('#roomLive');if(!w)return;const a=document.activeElement,id=a?.id,sc=$('#feedList')?.scrollTop||0;w.innerHTML=liveMarkup(currentRun());crewAfter();const fl=$('#feedList');if(fl)fl.scrollTop=sc;if(id){const t=document.getElementById(id);if(t&&!t.disabled)t.focus({preventScroll:true})}const sel=document.querySelector('[name=activeRun]'),r=currentRun();if(sel?.selectedOptions[0])sel.selectedOptions[0].textContent=r.id+' · '+r.status}
```

### setHover
```diff
--- 
+++ 
@@ -2 +2 @@
-function setHover(bar,ov,eid){const tv=$('#tv');if(!tv)return;[$('#hoverBand'),$('#laneBand')].forEach(b=>{if(!b)return;if(bar==null)b.hidden=true;else{b.hidden=false;b.style.left=(bar/N*100)+'%'}});tv.dataset.hl=ov||'';$$('.fi.hot').forEach(x=>x.classList.remove('hot'));if(bar!=null)$$('.fi[data-fbar="'+bar+'"]').forEach(x=>x.classList.add('hot'));const e=eid!=null?roomEv.find(x=>x.id===eid):bar!=null?(roomEv.filter(x=>x.bar===bar).at(-1)||roomEv.filter(x=>x.bar<=bar).at(-1)):null;const cb=$('#capBody');if(cb)cb.innerHTML=e?capHTML(e):capDefault}
+function setHover(bar,ov,eid){const tv=$('#tv');if(!tv||roomView!=='live')return;[$('#hoverBand'),$('#laneBand')].forEach(b=>{if(!b)return;if(bar==null)b.hidden=true;else{b.hidden=false;b.style.left=(bar/N*100)+'%'}});tv.dataset.hl=ov||'';$$('.fi.hot').forEach(x=>x.classList.remove('hot'));if(bar!=null)$$('.fi[data-fbar="'+bar+'"]').forEach(x=>x.classList.add('hot'));const e=eid!=null?roomEv.find(x=>x.id===eid):bar!=null?(roomEv.filter(x=>x.bar===bar).at(-1)||roomEv.filter(x=>x.bar<=bar).at(-1)):null;const cb=$('#capBody');if(cb)cb.innerHTML=e?capHTML(e):capDefault}
```

### render
```diff
--- 
+++ 
@@ -13 +13 @@
- eqPaint();
+ eqPaint();crewAfter();
@@ -18 +18 @@
- if(liveClick(act,arg,b)||modelClick(act,arg,b))return;
+ if(liveClick(act,arg,b)||modelClick(act,arg,b)||newClick(act,arg,b))return;
@@ -22 +22 @@
- case 'search':modal('Jump to',input('routeSearch','','search','class="search" placeholder="Type a screen or action…" aria-label="Search screens and actions" autocomplete="off"')+'<div id="routeResults" style="margin-top:10px">'+palette()+'</div>');break;
+ case 'search':askOpen();break;
```

### modelClick
```diff
--- 
+++ 
@@ -10,3 +10,4 @@
-/* ---------- Live access and safety controls (same engine, live book) ---------- */
-const GUARDS=[['dayloss','Daily loss ceiling reached','Pauses new entries until the 16:00 ET reset.'],['stale','Market data older than 5 seconds','Holds every new order. Existing stops stay at the broker.'],['timeout','A required agent times out','The run abstains. No order is sent on partial evidence.'],['uncovered','Shares held without a confirmed stop','Alerts you at once and blocks new entries.'],['expiry','Live authority expires','Agents drop back to research only in the live book.']];
-const bookOf=env=>env===S.env?S:S.other;
+
+/* ---------- Negotiable plan: stop and final target can be dragged while a proposal waits ---------- */
+let chartStatic=false,dragKind=null,dragRaf=0,roomView='live',storyId=null,storyRaf=0,teamSel=null,deskIdx=0,askLog=[];
+const stopOf=r=>r.plan?.stop??49.5,t2Of=r=>r.plan?.t2??51.1;
```

### desk
```diff
--- 
+++ 
@@ -2,5 +2,12 @@
-function desk(){const e=economics(),r=currentRun(),m=S.mandates[0],k=knownBar(r),vals=eqSeries();const evs=eventsFor(r).filter(x=>x.bar<=k).slice(-4).reverse(),tot=e.cash||1;
- const part=S.runs.find(x=>x.status==='Partial fill');
- return briefing()+(part&&S.alert?'<div class="attn-item">'+icon('shield')+'<div class="t"><b>'+esc(part.id)+' · 16 shares held · 0 confirmed protected</b><span>The stop order is awaiting broker confirmation. 24 shares are still working.</span></div>'+btn('Inspect position','openRun','',part.id)+'</div>':'')+
- '<div class="kpis"><div class="kpi">'+spark(vals.slice(-16),'var(--accent)')+'<div class="k">Account equity</div><div class="v">'+money(e.equity)+'</div><div class="f">Marked at the last close</div></div><div class="kpi"><div class="k">Available cash</div><div class="v">'+money(e.cash-e.reserved)+'</div><div class="hbar" role="img" aria-label="'+money(e.reserved)+' reserved"><i style="width:'+((tot-e.reserved)/tot*100)+'%;background:var(--teal-t)"></i><i style="flex:1;background:var(--amber)"></i></div><div class="f" style="margin-top:6px">'+money(e.reserved)+' reserved for orders</div></div><div class="kpi"><div class="k">Net trade contribution</div><div class="v '+(e.net>=0?'pos':'neg')+'">'+smoney(e.net)+'</div><div class="f">'+e.closedN+' closed trade'+(e.closedN===1?'':'s')+' · after fees and model spend</div></div><div class="kpi"><div class="k">Daily loss headroom</div><div class="v">'+money(m?m.dayLoss:0)+'</div><div class="hbar" role="img" aria-label="All of the daily loss limit remains"><i style="width:100%;background:var(--green)"></i></div><div class="f" style="margin-top:6px">Of '+money(m?m.dayLoss:0)+' · resets 16:00 ET</div></div></div>'+
- '<div class="grid2"><div class="stack">'+plot()+card('Opportunity radar',oppRows(candidates.slice(0,3),true),link('View all','opportunities','ghost'),'Ranked by risk-adjusted score · intraday')+'</div><div class="stack">'+card('What the crew just said','<div class="pad" style="padding-top:4px;padding-bottom:4px">'+(evs.length?evs.map(x=>'<div class="feedmini">'+aglyph(x.role)+'<div><b style="color:'+agentColor(x.role)+'">'+esc(actor(x))+'</b> <span class="mono dim" style="font-size:11.5px">'+clockAt(x.bar)+'</span><p><b style="color:var(--text)">'+esc(x.title)+'.</b> '+esc(x.detail)+'</p></div></div>').join(''):empty('No agent activity yet.'))+'</div>',link('Full transcript','room','ghost'),esc(r.id)+' · '+esc(r.status))+card('Active mandates','<div class="pad" style="padding-top:4px;padding-bottom:4px">'+S.mandates.map(x=>row(pair(x.name,x.strategy+' · '+x.authority),pill(x.paused?'Paused':'Active',x.paused?'warn':'mint'))).join('')+'</div>',link('Manage','mandates','ghost'))+'</div></div>'}
+function desk(){
+ const e=economics(),r=currentRun(),m=S.mandates[0],k=knownBar(r),q=deskQueue();deskIdx=Math.max(0,Math.min(deskIdx,q.length-1));
+ const st=crewStates(),evs=eventsFor(r).filter(x=>x.bar<=k),act=activeRuns()[0],word={think:'Thinking',tool:'Using a tool',done:'Done',idle:'On watch',queued:'Queued',wait:'Waiting',answer:'Answered'};
+ const strip='<section class="card strip" aria-label="Account at a glance"><div class="stat"><span class="eyebrow">'+EC()+' equity</span><b>'+money(e.equity)+'</b></div><div class="stat"><span class="eyebrow">Available</span><b>'+money(e.cash-e.reserved)+'</b></div><div class="stat"><span class="eyebrow">Reserved</span><b>'+money(e.reserved)+'</b></div><div class="stat"><span class="eyebrow">Net after all costs</span><b class="'+(e.net>=0?'pos':'neg')+'">'+smoney(e.net)+'</b></div><div class="stat"><span class="eyebrow">Loss headroom today</span><b>'+money(m?m.dayLoss:0)+'</b></div><span class="grow"></span>'+btn('New research run','newRun')+'</section>';
+ let main;
+ if(q.length){const it=q[deskIdx];main='<div class="qhead"><div><span class="eyebrow" style="color:var(--violet-t)">Needs you · '+(deskIdx+1)+' of '+q.length+'</span><h1 style="margin:4px 0 0;font-size:24px;font-weight:600;letter-spacing:-.02em">'+it.title+'</h1></div>'+(q.length>1?'<div class="actions"><button type="button" class="rbtn" data-do="deskNav" data-arg="-1" aria-label="Previous item" '+(deskIdx?'':'disabled')+'>'+icon('prev')+'</button><button type="button" class="rbtn" data-do="deskNav" data-arg="1" aria-label="Next item" '+(deskIdx<q.length-1?'':'disabled')+'>'+icon('next')+'</button></div>':'')+'</div>'+it.html}
+ else{const hh=act?holdings(act):null;main='<section class="card clear"><span class="pill mint">'+icon('check')+'All clear</span><h2>Nothing needs you right now.</h2><p class="muted" style="margin:0 0 16px;max-width:60ch">'+(act?'KITE is in play'+(hh.shares?' with '+hh.shares+' shares held':', the entry order is working')+'. The crew is managing it against the plan and will raise a hand here if a decision becomes yours.':e.closedN?'The last trade is closed and reconciled at '+smoney(e.net)+' after every cost. The crew is scanning for the next setup.':'No approvals are waiting and no shares are held.')+'</p><div class="actions">'+(act?btn('Watch the trade','openRun','primary',act.id):btn('Start a research run','newRun','primary'))+link('Open Agent Room','room')+'</div></section>'}
+ const watch='<section class="card"><div class="cardhead"><div><h2>What the crew is watching</h2><small>'+esc(r.id)+' · '+esc(r.status)+'</small></div>'+link('Agent Room','room','ghost')+'</div><div class="pad"><div class="crewgrid" style="grid-template-columns:repeat(auto-fill,minmax(150px,1fr))">'+roles.map((n,i)=>{const last=evs.filter(x=>x.role===i).at(-1),on=st[i]==='think'||st[i]==='tool';return '<div class="crewcell '+(on?'act':'')+'" style="--c:'+agentColor(i)+'">'+aglyph(i,on?'act':'')+'<div style="min-width:0"><b>'+shortRole[i]+'</b><small>'+(on||!last?word[st[i]]:esc(last.title))+'</small></div></div>'}).join('')+'</div><div class="eyebrow" style="margin:16px 0 4px">Next triggers</div>'+candidates.map(c=>row('<span style="font-size:13.5px"><b>'+c.sym+'</b> <span class="muted">· '+esc(c.strategy)+'</span></span>','<span class="dim" style="font-size:12.5px">'+esc(c.valid)+'</span>')).join('')+'</div></section>';
+ return strip+'<div class="deskq"><div>'+main+'</div>'+watch+'</div><div class="panels" style="grid-template-columns:repeat(auto-fit,minmax(min(100%,480px),1fr))">'+plot()+card('Opportunity radar',oppRows(candidates.slice(0,3),true),link('View all','opportunities','ghost'),'Ranked by risk-adjusted score')+'</div>';
+}
+
+/* ---------- Agent Room · Story view: scroll through the trade, the chart follows ---------- */
```

### liveClick
```diff
--- 
+++ 
@@ -5 +5 @@
- case 'approveReview':{const r=S.runs.find(x=>x.id===arg),m=mandate(r);modal('Review live order',pill('LIVE · real-money account','warn')+'<div style="font:600 22px/1.25 var(--font);letter-spacing:-.02em;margin:12px 0 4px">Buy 40 KITE · limit $50.05</div><div class="dim" style="font-size:12.5px;margin-bottom:8px">'+esc(l.broker)+' · '+esc(l.alias||'Live account')+' · '+esc(m?.name||'')+' · day order</div>'+row('Worst permitted entry','<span class="mono">$50.05</span>')+row('Cash to reserve','<span class="mono">$2,003.00</span>')+row('Stop trigger','<span class="mono">$49.50</span><small>Can fill below the trigger</small>')+row('Planned loss','<span class="mono neg">−$24.80</span>')+row('Gap-loss scenario','<span class="mono neg">−$46.60</span>')+row('Estimated model cost','<span class="mono">$0.84</span>')+'<label class="check" style="margin-top:12px"><input type="checkbox" id="liveAck">I have read the terms and want this order sent to my live account.</label><div class="formactions"><button type="button" class="btn primary lg" id="liveApprove" data-do="approve" data-arg="'+esc(arg)+'" disabled>Approve live order</button>'+btn('Not now','close','lg')+'</div><p class="dim" style="font-size:12px;margin:10px 0 0">This prototype simulates the broker. No real order is sent.</p>');return true}
+ case 'approveReview':{const r=S.runs.find(x=>x.id===arg),m=mandate(r);modal('Review live order',pill('LIVE · real-money account','warn')+'<div style="font:600 22px/1.25 var(--font);letter-spacing:-.02em;margin:12px 0 4px">Buy 40 KITE · limit $50.05</div><div class="dim" style="font-size:12.5px;margin-bottom:8px">'+esc(l.broker)+' · '+esc(l.alias||'Live account')+' · '+esc(m?.name||'')+' · day order</div>'+row('Worst permitted entry','<span class="mono">$50.05</span>')+row('Cash to reserve','<span class="mono">$2,003.00</span>')+row('Stop trigger','<span class="mono">'+money(planNums(r).s)+'</span><small>Can fill below the trigger</small>')+row('Planned loss','<span class="mono neg">−'+money(planNums(r).loss)+'</span>')+row('Gap-loss scenario','<span class="mono neg">−'+money(planNums(r).gap)+'</span>')+row('Estimated model cost','<span class="mono">$0.84</span>')+'<label class="check" style="margin-top:12px"><input type="checkbox" id="liveAck">I have read the terms and want this order sent to my live account.</label><div class="formactions"><button type="button" class="btn primary lg" id="liveApprove" data-do="approve" data-arg="'+esc(arg)+'" disabled>Approve live order</button>'+btn('Not now','close','lg')+'</div><p class="dim" style="font-size:12px;margin:10px 0 0">This prototype simulates the broker. No real order is sent.</p>');return true}
```
