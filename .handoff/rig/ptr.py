#!/usr/bin/python3
# ptr.py X Y [button|-] [dwell]: absolute move on 900x700, click. 272 left, 273 right
import os,socket,struct,sys,time
s=socket.socket(socket.AF_UNIX); s.connect(os.environ["XDG_RUNTIME_DIR"]+"/"+os.environ.get("WAYLAND_DISPLAY","wayland-1"))
def msg(o,op,b=b""): s.sendall(struct.pack("<IHH",o,op,8+len(b))+b)
def st(t): b=t.encode()+b"\0"; return struct.pack("<I",len(b))+b+b"\0"*(-len(b)%4)
msg(1,1,struct.pack("<I",2)); msg(1,0,struct.pack("<I",3))
buf=b"";g={};done=False
while not done:
    buf+=s.recv(65536)
    while len(buf)>=8:
        o,op,l=struct.unpack("<IHH",buf[:8])
        if len(buf)<l: break
        b=buf[8:l]; buf=buf[l:]
        if o==2 and op==0:
            n,sl=struct.unpack("<II",b[:8]); name=b[8:8+sl-1].decode(); v=struct.unpack("<I",b[-4:])[0]; g[name]=(n,v)
        if o==3: done=True
def bind(i,nid,v): n,_=g[i]; msg(2,0,struct.pack("<I",n)+st(i)+struct.pack("<II",v,nid))
bind("zwlr_virtual_pointer_manager_v1",4,1); msg(4,0,struct.pack("<II",0,5))
now=lambda: int(time.monotonic()*1000)&0xffffffff
def move(x,y): msg(5,1,struct.pack("<IIIII",now(),int(x),int(y),900,700)); msg(5,4)
def click(b):
    for st_ in (1,0): msg(5,2,struct.pack("<III",now(),b,st_)); msg(5,4); time.sleep(.05)
time.sleep(.3)
a=sys.argv[1:]
while len(a)>=3:
    x,y,b=a[:3]; a=a[3:]
    move(float(x)-2,float(y)); time.sleep(.1); move(float(x),float(y)); time.sleep(.2)
    if b!="-": click(int(b))
    time.sleep(.6)
time.sleep(float(a[0]) if a else 1)
