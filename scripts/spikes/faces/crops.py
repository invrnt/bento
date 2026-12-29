import sys,os,glob,random,csv,numpy as np,cv2
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); from common import *
det=YuNet(0.5); random.seed(0)
def crop(img,pad=0):
    if pad: img=cv2.copyMakeBorder(img,pad,pad,pad,pad,cv2.BORDER_CONSTANT,value=0)
    h,w=img.shape[:2]; fs=det.detect(img)
    if not fs: return None
    c=np.array([w/2,h/2]); f=min(fs,key=lambda f:np.linalg.norm(f[0][:2]+f[0][2:]/2-c))
    return align(img,f[1])
out={}
# LFW clustering set
d='/tmp/frdata/lfw/lfw'; ppl=sorted(os.listdir(d)); paths=[];labels=[]
singles=[p for p in ppl if len(os.listdir(f"{d}/{p}"))==1]; random.shuffle(singles)
for p in ppl:
    fs=sorted(os.listdir(f"{d}/{p}"))
    if len(fs)>=5:
        for f in fs[:30]: paths.append(f"{d}/{p}/{f}"); labels.append(p)
for p in singles[:1500]: paths.append(f"{d}/{p}/{os.listdir(d+'/'+p)[0]}"); labels.append(p)
C=[];L=[];miss=0
for p,l in zip(paths,labels):
    c=crop(cv2.imread(p))
    if c is None: miss+=1; continue
    C.append(c);L.append(l)
np.savez("/tmp/frbench/crops_lfwclu.npz",crops=np.array(C),labels=np.array(L)); print("lfw",len(C),"miss",miss)
for name,root,col,pad in [("calfw","/tmp/frdata/calfw/raw/","image_a_raw_path",0),("cplfw","/tmp/frdata/cplfw/train/","image_a_path",60)]:
    rows=[r for r in csv.DictReader(open(f"/tmp/frdata/{name}/pairs.csv")) if int(r["fold_id"])<=4]
    colb=col.replace("_a_","_b_"); uniq=sorted({r[col] for r in rows}|{r[colb] for r in rows}); idx={u:i for i,u in enumerate(uniq)}
    C=[];miss=0
    for u in uniq:
        img=cv2.imread(root+u); c=crop(img,pad)
        if c is None: miss+=1; c=cv2.resize(img,(112,112))
        C.append(c)
    pairs=np.array([[idx[r[col]],idx[r[colb]],int(r["is_same"]),int(r["fold_id"])] for r in rows])
    np.savez(f"/tmp/frbench/crops_{name}.npz",crops=np.array(C),pairs=pairs); print(name,len(C),"miss(fallback resize)",miss,"pairs",len(pairs))
