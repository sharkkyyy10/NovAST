#!/usr/bin/env python3
"""Why the primary measure and the strict one disagree, and where modified needs were lost."""
import json, random, sys
from collections import Counter
from pathlib import Path
rows=[json.loads(l) for f in sorted((Path(__file__).parent/"results"/(sys.argv[1] if len(sys.argv)>1 else "pilot")).glob("*.jsonl")) for l in f.open()]
by={(r["commit"],r["toc"],r["method"]):r for r in rows}
cs=sorted({r["commit"] for r in rows}); T=1000
leaf=lambda h:h.split("::")[1].split(".")[-1]
print("items chosen per commit:",{m:round(sum(len(by[c,T,m]["chosen"]) for c in cs)/len(cs),1) for m in("model","learned","graph","bm25")})
print("mean tokens per chosen item:",{m:round(sum(by[c,T,m]["spent"] for c in cs)/max(1,sum(len(by[c,T,m]["chosen"]) for c in cs))) for m in("model","learned","graph","bm25")})
w=Counter(n for c in cs for n in by[c,T,"ideal"]["want_used"]); tot=sum(w.values())
print("reachable 'used' needs:",tot,"most common:",w.most_common(25))
for m in("model","learned"):
    h=Counter(n for c in cs for n in by[c,T,"ideal"]["want_used"] if n in {leaf(k) for k in by[c,T,m]["chosen"]}); print(m,"used hits:",h.most_common(12))
# mean over commits, so that big commits do not dominate
for num,den,lab in(("hits","reachable","all"),("hits_strict","reachable_strict","strict")):
    k=[c for c in cs if by[c,T,"model"][den]]
    print(lab,"mean per commit, n =",len(k),{m:round(100*sum(by[c,T,m][num]/by[c,T,m][den] for c in k)/len(k),1) for m in("model","learned","graph","bm25","random","model, wrong issue")})
    d=[by[c,T,"model"][num]/by[c,T,"model"][den]-by[c,T,"learned"][num]/by[c,T,"learned"][den] for c in k]
    rng=random.Random(1); b=sorted(sum(rng.choices(d,k=len(d)))/len(d) for _ in range(10000)); print("   model − learned",[round(100*x,1) for x in(sum(d)/len(d),b[250],b[9750])], "top 5 commits hold",round(100*sum(sorted((by[c,T,"model"][den] for c in k),reverse=True)[:5])/sum(by[c,T,"model"][den] for c in k)),"% of needs")
for t in sorted({r['toc'] for r in rows}):
    n=Counter()
    for c in cs:
        i=by[c,t,"ideal"]; ch=set(by[c,t,"model"]["chosen"]); 
        for k in i["want_modified"]: n["listed, chosen" if k in ch else "listed, not chosen"]+=1
        for k in i["modified_not_listed"]: n["not listed, but asked for anyway" if k in ch else "not listed"]+=1
        n["in the base (any form)"]+=i["edits"]-len(i["want_modified"])-len(i["modified_not_listed"])
    print("modified definitions, contents",t,dict(n),"total",sum(n.values()))
rng=random.Random(3); miss=[(c,k) for c in cs for k in by[c,T,"ideal"]["want_modified"] if k not in by[c,T,"model"]["chosen"]]
tasks={}
for f in (Path(__file__).parent/"data").glob("*.tasks.json"): tasks.update(json.load(f.open()))
print("\nsample of listed but not chosen (",len(miss),"):")
for c,k in rng.sample(miss,14): print(c[:8],"|",tasks[c]["title"][:80],"| needed",k,"| asked",json.loads(by[c,T,"model"]["reply"])["expand"][:3])
