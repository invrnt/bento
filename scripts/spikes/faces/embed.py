import os,sys,time,numpy as np
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); from common import *
name=sys.argv[1]; r=Rec(name,4); res={}
def emb_batch(C):
    if name=="sface": return np.array([r.embed(c) for c in C])
    out=[]
    for i in range(0,len(C),32):
        x=C[i:i+32]; x=x[...,::-1] if r.rgb else x
        x=((x.astype(np.float32)-127.5)/127.5).transpose(0,3,1,2)
        try: e=r.s.run(None,{r.inp:np.ascontiguousarray(x)})[0]
        except Exception: e=np.vstack([r.s.run(None,{r.inp:np.ascontiguousarray(xx[None])})[0] for xx in x])
        out.append(e)
    e=np.vstack(out); return e/np.linalg.norm(e,axis=1,keepdims=True)
for ds in ["lfwclu","calfw","cplfw"]:
    C=np.load(f"/tmp/frbench/crops_{ds}.npz")["crops"]; res[ds]=emb_batch(C)
    res[ds+"_flip"]=res[ds] if name=="auraface" else emb_batch(np.ascontiguousarray(C[:,:,::-1]))
C=np.load("/tmp/frbench/crops_lfwclu.npz")["crops"][:150]
for c in C[:10]: r.embed(c)
t=time.perf_counter()
for c in C: r.embed(c)
res["ms_per_face"]=np.array(1000*(time.perf_counter()-t)/len(C))
np.savez(f"/tmp/frbench/emb_{name}.npz",**res); print(name,"ms/face",float(res["ms_per_face"]))
