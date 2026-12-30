import numpy as np,glob,json,os
from sklearn.cluster import AgglomerativeClustering
from collections import Counter
def verif(E,P):
    s=(E[P[:,0]]*E[P[:,1]]).sum(1); y=P[:,2]; f=P[:,3]; accs=[]
    for k in np.unique(f):
        tr=f!=k; ths=np.linspace(-0.2,0.9,221)
        th=ths[np.argmax([((s[tr]>t)==y[tr]).mean() for t in ths])]; accs.append(((s[~tr]>th)==y[~tr]).mean())
    neg=np.sort(s[y==0])[::-1]; t1=neg[int(0.01*len(neg))]
    return float(np.mean(accs)), float((s[y==1]>t1).mean())
def pair_prf(pred,lab):
    # pairwise precision/recall via contingency
    from collections import defaultdict
    c=Counter(zip(pred,lab)); tp=sum(v*(v-1)/2 for v in c.values())
    pp=sum(v*(v-1)/2 for v in Counter(pred).values()); ap=sum(v*(v-1)/2 for v in Counter(lab).values())
    p=tp/pp if pp else 1.0; r=tp/ap; return p,r
def clus(E,lab):
    out=[]; D=np.clip(1-E@E.T,0,2)
    for th in np.arange(0.10,1.00,0.025):
        pred=AgglomerativeClustering(n_clusters=None,metric="precomputed",linkage="average",distance_threshold=th).fit_predict(D)
        p,r=pair_prf(pred,lab); out.append((round(float(th),3),p,r,2*p*r/(p+r+1e-9),len(set(pred))))
    best=max(out,key=lambda x:x[3]); hp=[o for o in out if o[1]>=0.99]; hp=max(hp,key=lambda x:x[2]) if hp else None
    return best,hp
import sys
FLIP=float(sys.argv[1]) if len(sys.argv)>1 else 1.0
res={}
for f in sorted(glob.glob("/tmp/frbench/emb_*.npz")):
    n=f.split("emb_")[1][:-4]; z=np.load(f); r={"ms_per_face":round(float(z["ms_per_face"]),1)}
    for ds in ["calfw","cplfw"]:
        P=np.load(f"/tmp/frbench/crops_{ds}.npz")["pairs"]; E=z[ds]+FLIP*z[ds+"_flip"]; E/=np.linalg.norm(E,axis=1,keepdims=True)
        r[ds+"_acc"],r[ds+"_tar@far1%"]=verif(E,P)
    lab=np.load("/tmp/frbench/crops_lfwclu.npz")["labels"]; E=z["lfwclu"]+FLIP*z["lfwclu_flip"]; E/=np.linalg.norm(E,axis=1,keepdims=True)
    b,hp=clus(E,lab); r["clu_bestF1"]=b; r["clu_recall_at_prec99"]=hp
    import csv,re
    for ds,col in [("calfw","image_a_raw_path"),("cplfw","image_a_path")]:
        rows=[x for x in csv.DictReader(open(f"/tmp/frdata/{ds}/pairs.csv")) if int(x["fold_id"])<=4]
        colb=col.replace("_a_","_b_"); uniq=sorted({x[col] for x in rows}|{x[colb] for x in rows})
        lab=np.array([re.sub(r"_\d+\.jpg$","",u.split("/")[-1]) for u in uniq])
        E=z[ds]+FLIP*z[ds+"_flip"]; E/=np.linalg.norm(E,axis=1,keepdims=True); b,hp=clus(E,lab)
        r[ds+"_clu_bestF1"]=b; r[ds+"_clu_recall_at_prec99"]=hp
    res[n]=r; print(n,json.dumps(r),flush=True)
json.dump(res,open(f"/tmp/frbench/results_flip{int(FLIP)}.json","w"),indent=1)
