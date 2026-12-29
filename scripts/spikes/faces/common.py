import cv2, numpy as np, onnxruntime as ort, os, time
ort.set_default_logger_severity(3)
M="/tmp/frdata/models/"
TPL=np.array([[38.2946,51.6963],[73.5318,51.4800],[56.0252,71.7366],[41.5493,92.3655],[70.7299,92.2041]],np.float32)
def align(img,kps):
    T,_=cv2.estimateAffinePartial2D(kps.astype(np.float32),TPL,method=cv2.LMEDS)
    return cv2.warpAffine(img,T,(112,112),borderValue=0)
def sess(f,th=4):
    o=ort.SessionOptions(); o.intra_op_num_threads=th; o.inter_op_num_threads=1
    return ort.InferenceSession(M+f,o,providers=["CPUExecutionProvider"])
class Rec:
    # name -> (file, rgb?)
    SPEC={"sface":("sface.onnx",None),"auraface":("auraface.onnx",True),"buffalo_l":("bl_rec.onnx",True),
          "buffalo_s":("bs_rec.onnx",True),"hyperface":("hyperface.onnx",False)}
    def __init__(s,name,th=4):
        s.name=name; f,s.rgb=s.SPEC[name]
        if name=="sface": s.cv=cv2.FaceRecognizerSF.create(M+f,"")
        else: s.s=sess(f,th); s.inp=s.s.get_inputs()[0].name
    def embed(s,face):  # face: 112x112 BGR uint8
        if s.name=="sface": e=s.cv.feature(face).ravel()
        else:
            x=face[:,:,::-1] if s.rgb else face
            x=((x.astype(np.float32)-127.5)/127.5).transpose(2,0,1)[None]
            e=s.s.run(None,{s.inp:x})[0].ravel()
        return e/np.linalg.norm(e)
class YuNet:
    def __init__(s,score=0.6): s.d=cv2.FaceDetectorYN.create(M+"yunet.onnx","",(320,320),score,0.3,5000)
    def detect(s,img,maxside=640):
        h,w=img.shape[:2]; r=min(1.0,maxside/max(h,w)); im=cv2.resize(img,(int(w*r),int(h*r))) if r<1 else img
        s.d.setInputSize((im.shape[1],im.shape[0])); _,f=s.d.detect(im)
        if f is None: return []
        return [(fr[:4]/r, fr[4:14].reshape(5,2)/r, fr[14]) for fr in f]
class SCRFD:  # buffalo_l det_10g, reference only (non-commercial weights)
    def __init__(s,score=0.5,th=4): s.s=sess("bl_det.onnx",th); s.score=score
    def detect(s,img,size=640):
        h,w=img.shape[:2]; r=size/max(h,w); nh,nw=int(h*r),int(w*r)
        canvas=np.zeros((size,size,3),np.uint8); canvas[:nh,:nw]=cv2.resize(img,(nw,nh))
        blob=cv2.dnn.blobFromImage(canvas,1/128,(size,size),(127.5,127.5,127.5),swapRB=True)
        out=s.s.run(None,{s.s.get_inputs()[0].name:blob}); boxes=[];kpss=[];scores=[]
        for i,st in enumerate([8,16,32]):
            sc=out[i].ravel(); bb=out[i+3]*st; kp=out[i+6]*st; g=size//st
            ctr=np.stack(np.mgrid[:g,:g][::-1],-1).reshape(-1,2).astype(np.float32)*st; ctr=np.repeat(ctr,2,0)
            m=sc>=s.score
            b=np.hstack([ctr-bb[:,:2],ctr+bb[:,2:]])[m]; k=(kp.reshape(-1,5,2)+ctr[:,None])[m]
            boxes.append(b);kpss.append(k);scores.append(sc[m])
        b=np.vstack(boxes);k=np.vstack(kpss);sc=np.concatenate(scores)
        if len(sc)==0: return []
        xywh=np.hstack([b[:,:2],b[:,2:]-b[:,:2]])
        keep=cv2.dnn.NMSBoxes(xywh.tolist(),sc.tolist(),s.score,0.4)
        return [(xywh[i]/r,k[i]/r,sc[i]) for i in np.array(keep).ravel()]
