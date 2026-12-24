#!/usr/bin/env python3
"""Compare two GDSII streams element by element, without ICStudio code.

Boundaries are compared up to start point and winding; an omitted SREF ANGLE
means 0. Prints the element count, or the differences and exits 1.
"""
import sys,struct,collections
def elems(path):
    b=open(path,"rb").read(); i=0; out=collections.Counter(); cur=None; strname=None
    while i+4<=len(b):
        L,t=struct.unpack(">HB",b[i:i+3]); d=b[i+4:i+L]
        if t==0x06: strname=d.rstrip(b"\0")
        if t in(8,9,10,11,12,0x15,0x2d): cur={"kind":t}
        elif t==0x11:
            k=cur["kind"]; xy=cur[0x10]
            if k==8:
                ring=xy[:-1]; n=len(ring)
                xy=min(tuple(r[j:]+r[:j]) for r in (ring,ring[::-1]) for j in range(n))
            out[(strname,k,cur.get(0x0d),cur.get(0x0e,cur.get(0x16)),tuple(xy),cur.get(0x0f),cur.get(0x19),cur.get(0x12),cur.get(0x1c,bytes(8)) if k==10 else None,(cur.get(0x1a,b"\0\0")[0]&0x80) if k==10 else 0)]+=1
            cur=None
        elif cur is not None:
            if t==0x10: cur[t]=[struct.unpack(">ii",d[j:j+8]) for j in range(0,len(d),8)]
            else: cur[t]=d
        i+=L
        if t==0x04: break
    return out
a,b=elems(sys.argv[1]),elems(sys.argv[2])
if a!=b: print("DIFF",sys.argv[1],"missing",sum((a-b).values()),"extra",sum((b-a).values()), list((a-b))[:2], list((b-a))[:2]); sys.exit(1)
print(sum(a.values()))
