#!/usr/bin/env python3
"""Second round: fixed measure, retrained ranker. round2.py <results folder>. Standard library only."""
import json, random, sys
from collections import Counter
from pathlib import Path
rows=[json.loads(l) for f in sorted((Path(__file__).parent/"results"/sys.argv[1]).glob("*.jsonl")) for l in f.open()]
by={(r["commit"],r["method"]):r for r in rows}
info={r["commit"]:(r["repo"],r["date"]) for r in rows}
ALL=sorted(info); NEW=[c for c in ALL if info[c][1]>="2026-04-01"]; OLD=[c for c in ALL if c not in NEW]
def rate(cs,m,num,den):
    d=sum(by[c,m][den] for c in cs); return 100*sum(by[c,m][num] for c in cs)/d if d else float("nan")
def diff(cs,a,b,num,den,n=10000):
    rng=random.Random(7); groups=[[(by[c,a][num],by[c,b][num],by[c,a][den]) for c in cs if info[c][0]==p] for p in sorted({info[c][0] for c in cs})]
    out=[]
    for _ in range(n):
        x=d=0
        for g in groups:
            for u,v,w in rng.choices(g,k=len(g)): x+=u-v; d+=w
        if d: out.append(100*x/d)
    out.sort(); return "%+5.1f [%+.1f, %+.1f]"%(rate(cs,a,num,den)-rate(cs,b,num,den),out[int(.025*len(out))],out[int(.975*len(out))]),out[int(.025*len(out))]
H=("hits","reachable"); HS=("hits_strict","reachable_strict"); R=("covered","needs"); E=("edits_full","edits")
print("commits",len(ALL),Counter(v[0] for v in info.values()),"after cutoff",len(NEW)," needs",sum(by[c,"model"]["needs"] for c in ALL),"reachable",sum(by[c,"model"]["reachable"] for c in ALL),"of them modified",sum(by[c,"model"]["reachable_strict"] for c in ALL))
bad=[c for c in ALL if by[c,"model"]["turns"]!=1 or not by[c,"model"]["valid"]]; print("multi-turn or invalid replies:",len(bad))
print("\nselection recall %          all  after  before  modified   spent")
for m in("ideal","model","learned","graph","bm25","random","learned, same count","graph, same count","bm25, same count"):
    print("%-24s %6.1f %6.1f %6.1f %8.1f %8.0f"%(m,rate(ALL,m,*H),rate(NEW,m,*H),rate(OLD,m,*H),rate(ALL,m,*HS),sum(by[c,m]["spent"] for c in ALL)/len(ALL)))
lows={}
for name,cs in(("all",ALL),("after cutoff",NEW),("before",OLD),("scrapy",[c for c in ALL if "scrapy" in info[c][0]]),("fzf",[c for c in ALL if "fzf" in info[c][0]])):
    if not cs: continue
    for b in("learned","graph","bm25","random"):
        t,lo=diff(cs,"model",b,*H); lows[name,b]=lo; print("model − %-8s %-13s n=%3d  %s"%(b,name,len(cs),t))
print("modified only:",diff(ALL,"model","learned",*HS)[0])
W=[c for c in ALL if(c,"model, wrong issue") in by]
if W: print("wrong issue, n =",len(W),"right %.1f wrong %.1f ranker %.1f"%tuple(rate(W,m,*H) for m in("model","model, wrong issue","learned")),"  right − wrong",diff(W,"model","model, wrong issue",*H)[0])
print("\ntotal recall / edit-recall @ tokens")
for m in("ideal","model","learned","push, packed","push, window","push, base + bm25","push, base + random"):
    print("%-22s %5.1f / %5.1f @ %5.0f"%(m,rate(ALL,m,*R),rate(ALL,m,*E),sum(by[c,m]["tokens"] for c in ALL)/len(ALL)))
for lab,x in(("recall",R),("edit-recall",E)):
    for b in("push, packed","push, window"): print("  model − %-13s %-12s %s   after cutoff %s"%(b,lab,diff(ALL,"model",b,*x)[0],diff(NEW,"model",b,*x)[0]))
c=Counter()
for h in ALL:
    r=by[h,"model"]
    for k in("served","unlisted","already","over_cap","unknown"): c[k]+=r[k]
    c["empty"]+=r["spent"]==0
n=len(ALL); print("requests",dict(c)); print("input %.0f output %.0f tokens, %.1f s"%tuple(sum(by[h,"model"][k] for h in ALL)/n for k in("prompt_tokens","output_tokens","seconds")))
f=Counter()
for h in ALL:
    i=by[h,"ideal"]; ch=set(by[h,"model"]["chosen"])
    for k in i["want_modified"]: f["listed, chosen" if k in ch else "listed, not chosen"]+=1
    f["not listed"]+=len(i["modified_not_listed"]); f["in the base"]+=i["edits"]-len(i["want_modified"])-len(i["modified_not_listed"])
print("modified definitions:",dict(f))
print("\nDECISION:","GO" if lows["all","learned"]>0 and lows["after cutoff","learned"]>0 else "STOP")
