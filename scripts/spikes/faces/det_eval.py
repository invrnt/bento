import os,sys,random,time,numpy as np,cv2
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); from common import *
R="/tmp/frdata/wider/"
L=open(R+"wider_face_split/wider_face_val_bbx_gt.txt").read().split("\n"); i=0; gt={}
while i<len(L) and L[i]:
    f=L[i]; n=int(L[i+1]); bx=[list(map(int,l.split()[:4])) for l in L[i+2:i+2+max(n,1)]][:n]
    inv=[int(l.split()[7]) for l in L[i+2:i+2+max(n,1)]][:n]
    gt[f]=np.array([b for b,v in zip(bx,inv) if not v]).reshape(-1,4); i+=2+max(n,1)
random.seed(1); files=random.sample(sorted(gt),600)
class Blaze:
    def __init__(s,score=0.6):
        s.s=sess("blaze.onnx"); s.score=score; a=[]
        for fm,n in [(16,2),(8,6)]:
            for y in range(fm):
                for x in range(fm): a+= [((x+.5)/fm,(y+.5)/fm)]*n
        s.a=np.array(a,np.float32)
    def detect(s,img):
        h,w=img.shape[:2]; m=max(h,w); c=np.zeros((m,m,3),np.uint8); c[:h,:w]=img
        x=cv2.resize(c,(256,256))[:,:,::-1].astype(np.float32)/255
        o=s.s.run(None,{"image":x.transpose(2,0,1)[None]})
        raw=np.vstack([o[0][0],o[1][0]]); sc=np.concatenate([o[2][0],o[3][0]]).ravel()
        if sc.max()>1 or sc.min()<0: sc=1/(1+np.exp(-np.clip(sc,-100,100)))
        k=sc>=s.score
        if not k.any(): return []
        r=raw[k]; a=s.a[k]; cx=r[:,0]/256+a[:,0]; cy=r[:,1]/256+a[:,1]; bw=r[:,2]/256; bh=r[:,3]/256
        b=np.stack([cx-bw/2,cy-bh/2,bw,bh],1)*m
        keep=cv2.dnn.NMSBoxes(b.tolist(),sc[k].tolist(),s.score,0.3)
        return [(b[j],None,sc[k][j]) for j in np.array(keep).ravel()]
def iou(a,B):
    x1=np.maximum(a[0],B[:,0]);y1=np.maximum(a[1],B[:,1]);x2=np.minimum(a[0]+a[2],B[:,0]+B[:,2]);y2=np.minimum(a[1]+a[3],B[:,1]+B[:,3])
    I=np.clip(x2-x1,0,None)*np.clip(y2-y1,0,None); return I/(a[2]*a[3]+B[:,2]*B[:,3]-I+1e-9)
def run(name,det,minpx=32):
    recs=[];npos=0;T=0
    for f in files:
        img=cv2.imread(R+"WIDER_val/images/"+f); G=gt[f]; big=np.minimum(G[:,2],G[:,3])>=minpx if len(G) else np.zeros(0,bool)
        npos+=big.sum(); t=time.perf_counter(); D=det.detect(img); T+=time.perf_counter()-t
        D=sorted(D,key=lambda d:-d[2]); used=np.zeros(len(G),bool)
        for b,_,sc in D:
            if len(G)==0: recs.append((sc,0));continue
            o=iou(b,G); o[used]=0; j=o.argmax()
            if o[j]>=0.5:
                used[j]=True
                if big[j]: recs.append((sc,1))
            elif min(b[2],b[3])>=minpx: recs.append((sc,0))
    recs.sort(key=lambda x:-x[0]); tp=np.cumsum([r[1] for r in recs]); fp=np.cumsum([1-r[1] for r in recs])
    rec=tp/npos; prec=tp/(tp+fp); ap=0
    for t in np.linspace(0,1,101): p=prec[rec>=t]; ap+=(p.max() if len(p) else 0)/101
    print(f"{name}: AP@0.5 (faces>={minpx}px) {ap:.3f}  max recall {rec[-1]:.3f}  ms/img {1000*T/len(files):.1f}",flush=True)
dets={"yunet_640":YuNet(0.3),"scrfd10g_640(NC ref)":SCRFD(0.3),"blazeface_back":Blaze(0.5)}
for n,d in dets.items():
    for mp in (32,64): run(n,d,mp)
y=YuNet(0.3); y.detect_=y.detect; y.detect=lambda im: y.detect_(im,1280)
for mp in (32,64): run("yunet_1280",y,mp)
