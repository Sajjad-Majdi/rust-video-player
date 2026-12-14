"""Make the songs for musictest.py with ffmpeg. usage: python musicfiles.py <folder>"""
import subprocess, os, struct, shutil, sys
M=sys.argv[1]
def d(*p):
    x=os.path.join(M,*p); os.makedirs(os.path.dirname(x),exist_ok=True); return x
def ff(*a):
    r=subprocess.run(["ffmpeg","-v","error","-y",*a],capture_output=True,text=True,creationflags=0x08000000)
    if r.returncode: print("FF",a[-1],r.stderr[-300:])
from PIL import Image, ImageDraw
def cover(p,c1,c2,size=(1000,1000),fmt=None):
    im=Image.new("RGB",size,c1); g=ImageDraw.Draw(im); w,h=size
    g.ellipse((w*.2,h*.2,w*.8,h*.8),fill=c2); g.rectangle((0,h*.85,w,h),fill=(20,20,30)); im.save(p)
cover(d("cov1.jpg"),(230,60,40),(250,190,40)); cover(d("cov2.png"),(30,80,200),(40,220,190),(600,900))
def song(i,sec): # beat + tones
    f=[220,262,330,392,440,523,587,659,110][i%9]
    return ["-f","lavfi","-i",f"aevalsrc='0.35*sin(2*PI*{f}*t)*(0.5+0.5*sin(2*PI*0.5*t))+0.5*sin(2*PI*60*t)*exp(-12*mod(t,0.5))+0.15*(random(0)-0.5)*exp(-30*mod(t+0.25,0.5))':s=44100:d={sec}"]
meta=lambda t,a,b:["-metadata",f"title={t}","-metadata",f"artist={a}","-metadata",f"album={b}"]
c1,c2=d("cov1.jpg"),d("cov2.png")
F=lambda n:d("formats",n)
ff(*song(0,8),"-b:a","128k","-map_metadata","-1","-id3v2_version","0",d("raw.mp3"))
raw=open(d("raw.mp3"),"rb").read()
def id3(frames,ver=3):
    b=b""
    for k,v in frames: b+=k+struct.pack(">I",len(v))+b"\0\0"+v
    n=len(b); ss=bytes([(n>>21)&127,(n>>14)&127,(n>>7)&127,n&127]); return b"ID3"+bytes([ver,0,0])+ss+b
enc=lambda s:b"\0"+s.encode("cp1256")
apic=b"\0image/jpeg\0\x03\0"+open(c1,"rb").read()
open(F("01 cp1256.mp3"),"wb").write(id3([(b"TIT2",enc("بهار من")),(b"TPE1",enc("شادمهر عقیلی".replace("ی","ي"))),(b"TALB",enc("دهاتي")),(b"APIC",apic)])+raw)
lat=lambda s:b"\0"+s.encode("latin1")
open(F("08 latin.mp3"),"wb").write(id3([(b"TIT2",lat("Jóga")),(b"TPE1",lat("Björk")),(b"TALB",lat("Homogénic Motörhead Céline"))])+raw)
open(F("09 Artist X - Title Y.mp3"),"wb").write(raw)
# mojibake re-encoded in UTF-16
mj="شادمهر".encode("cp1256").decode("latin1")
open(F("12 moji16.mp3"),"wb").write(id3([(b"TIT2",b"\1\xff\xfe"+mj.encode("utf-16-le")),(b"TPE1",b"\1\xff\xfe"+"محسن چاوشی".encode("utf-16-le"))])+raw)
# id3v1 cp1256 only
t=lambda s,n:s.encode("cp1256")[:n].ljust(n,b"\0")
open(F("13 id3v1.mp3"),"wb").write(raw+b"TAG"+t("سلام",30)+t("ابي",30)+t("خليج",30)+b"1380"+b"\0"*30+b"\0")
ff(*song(1,8),"-i",c1,"-map","0:a","-map","1:v","-c:a","aac","-c:v","mjpeg","-disposition:v","attached_pic",*meta("M4A تست","خواننده","Album4"),F("02.m4a"))
ff(*song(2,8),"-i",c2,"-map","0:a","-map","1:v","-c:a","flac","-c:v","png","-disposition:v","attached_pic",*meta("Flac song","Flac Artist","AlbumF"),F("03.flac"))
ff(*song(3,8),"-c:a","libvorbis",*meta("Ogg song","Ogg Artist","AlbumO"),F("04.ogg"))
ff(*song(4,8),"-c:a","libopus",*meta("Opus آهنگ","Opus Artist","AlbumP"),F("05.opus"))
ff(*song(5,8),"-c:a","wmav2",*meta("Wma song","Wma Artist","AlbumW"),F("06.wma"))
ff(*song(6,8),*meta("Wav song","Wav Artist","AlbumV"),F("07.wav"))
ff(*song(7,8),"-write_id3v2","1",*meta("Aiff song","Aiff Artist","AlbumA"),F("10.aiff"))
ff(*song(8,8),"-ac","6","-c:a","ac3",F("11 surround.ac3"))
shutil.copy(d("raw.mp3"),d("foldercov","a.mp3")); shutil.copy(c2,d("foldercov","Cover.png"))
ba=bytearray(id3([(b"TIT2",lat("badcover")),(b"APIC",b"\0image/jpeg\0\x03\0"+os.urandom(5000))])+raw); open(d("badcov","a.mp3"),"wb").write(ba)
for i in range(3): open(d("broken",f"b{i}.mp3"),"wb").write(os.urandom(30000) if i else b"")
for i in range(5): ff(*song(i,4),*meta(f"T{i+1}","A","B"),d("modes",f"t{i+1}.mp3"))
shutil.copytree(d("modes","t1.mp3").rsplit(os.sep,1)[0],os.path.join(M,"partbroken"),dirs_exist_ok=True); open(d("partbroken","t3.mp3"),"wb").write(os.urandom(20000))
ff(*song(4,10),*meta("Only","One","X"),d("one","single.mp3"))
ff("-f","lavfi","-i","testsrc=s=1280x720:d=30:r=24",*song(1,30),"-c:v","libx264","-preset","veryfast","-c:a","aac",d("mixed","film.mkv"))
ff(*song(2,30),"-c:a","aac",d("mixed","film.mka"))
for i in (1,2): ff(*song(i+3,20),*meta(f"S{i}","Mix","X"),d("mixed",f"s{i}.mp3"))
open(d("mixed","s1.lrc"),"wb").write("[ti:x]\n[00:01.00]سلام\n[00:03.50]دنيا\n[00:06.00]\n[00:08.00][00:12.00]تكرار\n".encode("cp1256"))
ff(*song(1,240),"-b:a","192k",*meta("Four minutes","Long","L"),d("long","song4.mp3"))
ff(*song(2,1200),"-b:a","96k",*meta("Book","Reader","L"),d("long2","book.m4b.mp3"))
ff("-f","lavfi","-i","sine=f=1000:d=2","-f","lavfi","-i","anullsrc=d=3","-f","lavfi","-i","sine=f=100:d=2","-filter_complex","[0][1][2]concat=n=3:v=0:a=1","-b:a","192k",d("timing","tone.mp3"))
for i in range(2000): shutil.copy(d("modes","t1.mp3"),d("many",f"song {i:04}.mp3"))
for r,_,fs in os.walk(M):
    if "many" not in r: print(r[len(M):],[(f,os.path.getsize(os.path.join(r,f))) for f in fs])
