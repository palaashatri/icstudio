#!/usr/bin/env python3
"""Compare two GDSII streams element by element, without ICStudio code.

Boundaries are compared up to start point and winding; an omitted SREF ANGLE
means 0. A flush-ended path (PATHTYPE 0) counts as the rectangles it covers,
one per segment with square joins, which is how ICStudio stores it. Other
path ends and the database unit must be the same. Prints the element count, or the differences and exits 1.
"""
import sys,struct,collections
def ring_key(ring):
    n = len(ring)
    return min(tuple(r[j:] + r[:j]) for r in (ring, ring[::-1]) for j in range(n))


def flush_rings(points, width):
    half = width // 2
    for i, ((x0, y0), (x1, y1)) in enumerate(zip(points, points[1:])):
        assert x0 == x1 or y0 == y1, "slanted flush path"
        before = 0 if i == 0 else half
        after = 0 if i == len(points) - 2 else half
        if y0 == y1:
            low, high = (x0 - before, x1 + after) if x0 < x1 else (x1 - after, x0 + before)
            box = (low, y0 - half, high, y0 + half)
        else:
            low, high = (y0 - before, y1 + after) if y0 < y1 else (y1 - after, y0 + before)
            box = (x0 - half, low, x0 + half, high)
        a, b, c, d = box
        yield [(a, b), (c, b), (c, d), (a, d)]


def real8(data):
    value = int.from_bytes(data, "big")
    mantissa = value & ((1 << 56) - 1)
    exponent = ((value >> 56) & 0x7F) - 64
    return (-1 if value >> 63 else 1) * mantissa / (1 << 56) * 16.0 ** exponent


def elems(path):
    b=open(path,"rb").read(); i=0; out=collections.Counter(); cur=None; strname=None
    while i+4<=len(b):
        L,t=struct.unpack(">HB",b[i:i+3]); d=b[i+4:i+L]
        if t==0x06: strname=d.rstrip(b"\0")
        if t==0x03: out[("UNITS",float("%.12g" % real8(d[8:16])))]+=1
        if t in(8,9,10,11,12,0x15,0x2d): cur={"kind":t}
        elif t==0x11:
            k=cur["kind"]; xy=cur[0x10]
            if k==8:
                xy=ring_key(xy[:-1])
            if k==9 and struct.unpack(">h",cur.get(0x21,b"\0\0"))[0]==0:
                for ring in flush_rings(xy,struct.unpack(">i",cur[0x0f])[0]):
                    out[(strname,8,cur.get(0x0d),cur.get(0x0e),ring_key(ring),None,None,None,None,0,None)]+=1
                cur=None; i+=L
                continue
            out[(strname,k,cur.get(0x0d),cur.get(0x0e,cur.get(0x16)),tuple(xy),cur.get(0x0f),cur.get(0x19),cur.get(0x12),cur.get(0x1c,bytes(8)) if k==10 else None,(cur.get(0x1a,b"\0\0")[0]&0x80) if k==10 else 0,(cur.get(0x21),cur.get(0x30),cur.get(0x31)) if k==9 else None)]+=1
            cur=None
        elif cur is not None:
            if t==0x10: cur[t]=[struct.unpack(">ii",d[j:j+8]) for j in range(0,len(d),8)]
            else: cur[t]=d
        i+=L
        if t==0x04: break
    return out
a,b=elems(sys.argv[1]),elems(sys.argv[2])
if a!=b: print("DIFF",sys.argv[1],"missing",sum((a-b).values()),"extra",sum((b-a).values()), list((a-b))[:2], list((b-a))[:2]); sys.exit(1)
print(sum(n for key,n in a.items() if key[0]!="UNITS"))
